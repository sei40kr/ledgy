#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
states=$(mktemp -d)
trap 'rm -rf "$states"' EXIT

for config in *.cfg; do
	tlc -workers auto -metadir "$states" -config "$config" ConditionalWrites.tla
done
