#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp ConditionalWrites.tla ./*.cfg "$work"
cd "$work"
failed=0

for config in *.cfg; do
	case $config in
	without_*) want=breaks ;;
	*) want=holds ;;
	esac
	status=0
	tlc -workers auto -config "$config" ConditionalWrites.tla >log 2>&1 || status=$?
	# TLC exits with 12 or 13 when an invariant or a property is violated, and
	# with something else when it cannot run the model at all.
	case $status in
	0) got=holds ;;
	12 | 13) got=breaks ;;
	*) got="TLC failed with $status" ;;
	esac
	if [ "$got" = "$want" ]; then
		echo "ok   ${config%.cfg}: $got$(sed -nE 's/^Error: .* ([A-Za-z]+) is violated.*/ \1/p' log)"
	else
		echo "FAIL ${config%.cfg}: $got, expected $want"
		cat log
		failed=1
	fi
done

exit $failed
