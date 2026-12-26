#!/usr/bin/env bash
# Checks Ledgy.tla with TLC: the design as it is must hold, and each variant
# that drops one of its conditions must break. Needs `tlc`, which `nix develop`
# provides.
set -euo pipefail

cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failed=0

# The two scopes. Own items and transactions interact with each other, and
# lost responses with the writes of a single item, so checking them apart
# keeps the number of states small.
books="Items = {i1, i2} Names = {a, b} Docs = {} Txs = {t1, t2} Years = {y1, y2}
	MaxClosings = 2 LoseResponse = FALSE"
resends="Items = {i1} Names = {a} Docs = {d1, d2} Txs = {t1} Years = {y1, y2}
	MaxClosings = 2 LoseResponse = TRUE"

# check <holds|breaks> <scope> <MaxRev> [<condition to drop>]
check() {
	local want=$1 scope=$2 revisions=$3 drop=${4:-}
	local name=${drop:+without $drop} conditions="" condition value status=0 got
	name="${name:-every condition} ($scope)"
	for condition in CheckYear CheckRefs CheckLock CheckBase CheckName Token; do
		value=TRUE
		[ "$condition" = "$drop" ] && value=FALSE
		conditions+=" $condition = $value"
	done
	cat >"$work/Ledgy.cfg" <<-EOF
		SPECIFICATION Spec
		CONSTANTS None = None MaxRev = $revisions ${!scope}
			$conditions
		INVARIANTS UniqueNames LocksHeld RefsExact NoDangling SumsExact RefusedMeansUnwritten
		PROPERTIES Frozen AppendOnly
		CHECK_DEADLOCK FALSE
		SYMMETRY Symmetry
	EOF
	cp Ledgy.tla "$work"
	(cd "$work" && tlc -workers auto Ledgy.tla) >"$work/log" 2>&1 || status=$?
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

check holds books 3
check holds resends 3
check breaks books 2 CheckYear
check breaks books 2 CheckRefs
check breaks books 2 CheckLock
# Two revisions are too few to tell a write on a stale base apart.
check breaks books 3 CheckBase
check breaks books 2 CheckName
check breaks resends 2 Token

exit $failed
