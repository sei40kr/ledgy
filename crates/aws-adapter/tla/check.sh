#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failed=0

own_items_and_transactions="Items = {i1, i2} Names = {a, b} Docs = {} Txs = {t1, t2} Years = {y1, y2}
	MaxRev = 3 MaxClosings = 2 LoseResponse = FALSE"
lost_responses="Items = {i1} Names = {a} Docs = {d1, d2} Txs = {t1} Years = {y1, y2}
	MaxRev = 3 MaxClosings = 2 LoseResponse = TRUE"

check() {
	local want=$1 scope=$2 drop=${3:-}
	local name=${drop:+without $drop} conditions="" condition value status=0 got
	name="${name:-every condition} ($scope)"
	for condition in CheckYear CheckRefs CheckLock CheckBase CheckName ResendsCarryToken; do
		value=TRUE
		[ "$condition" = "$drop" ] && value=FALSE
		conditions+=" $condition = $value"
	done
	cat >"$work/ConditionalWrites.cfg" <<-EOF
		SPECIFICATION Spec
		CONSTANTS None = None ${!scope}
			$conditions
		INVARIANTS UniqueNames LocksHeld RefsExact NoDangling SumsExact RefusedMeansUnwritten
		PROPERTIES Frozen AppendOnly
		CHECK_DEADLOCK FALSE
		SYMMETRY Symmetry
	EOF
	cp ConditionalWrites.tla "$work"
	(cd "$work" && tlc -workers auto ConditionalWrites.tla) >"$work/log" 2>&1 || status=$?
	# TLC exits with 12 or 13 when an invariant or a property is violated, and
	# with something else when it cannot run the model at all.
	case $status in
	0) got=holds ;;
	12 | 13) got=breaks ;;
	*) got="TLC failed with $status" ;;
	esac
	if [ "$got" = "$want" ]; then
		echo "ok   $name: $got$(sed -nE 's/^Error: .* ([A-Za-z]+) is violated.*/ \1/p' "$work/log")"
	else
		echo "FAIL $name: $got, expected $want"
		cat "$work/log"
		failed=1
	fi
}

check holds own_items_and_transactions
check holds lost_responses
check breaks own_items_and_transactions CheckYear
check breaks own_items_and_transactions CheckRefs
check breaks own_items_and_transactions CheckLock
check breaks own_items_and_transactions CheckBase
check breaks own_items_and_transactions CheckName
check breaks lost_responses ResendsCarryToken

exit $failed
