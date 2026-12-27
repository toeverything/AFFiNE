#!/usr/bin/env bash
set -euo pipefail

export LC_ALL=C

fail() {
    printf 'ERROR: %s\n' "$*" >&2
    exit 1
}

[[ $# -eq 1 && -f $1 ]] || fail "Usage: $0 <path to libaffine_android_host.so>"
library=$1
readelf_command=${READELF:-readelf}

header=$("$readelf_command" -hW "$library")
grep -Eq 'Machine:[[:space:]]+AArch64$' <<< "$header" || fail "Expected an AArch64 ELF file"

dynamic=$("$readelf_command" -dW "$library")
# The numeric tags also work with readelf versions that do not name Android tags.
grep -Eiq '^[[:space:]]*0x0*60000011[[:space:]]' <<< "$dynamic" || fail "Missing DT_ANDROID_RELA"
grep -Eiq '^[[:space:]]*0x0*60000012[[:space:]]' <<< "$dynamic" || fail "Missing DT_ANDROID_RELASZ"
if grep -Eiq '^[[:space:]]*0x0*(23|24|25|6fffe000|6fffe001|6fffe003)[[:space:]]' <<< "$dynamic"; then
    fail "Android API 24 does not support RELR"
fi

sections=$("$readelf_command" -SW "$library")
read -r reloc_offset reloc_size < <(
    awk '$0 ~ /^ *\[ *[0-9]+\]/ {
        sub(/^ *\[ *[0-9]+\] */, "")
        if ($1 == ".rela.dyn") print $4, $5
    }' <<< "$sections"
) || fail "Missing .rela.dyn"
(( 16#$reloc_size > 4 )) || fail "Empty .rela.dyn"
magic=$(dd if="$library" bs=1 skip="$((16#$reloc_offset))" count=4 2>/dev/null)
[[ $magic == APS2 ]] || fail "Missing APS2 header in .rela.dyn"

for name in .eh_frame .gcc_except_table; do
    awk -v name="$name" '
        /^ *\[ *[0-9]+\]/ {
            sub(/^ *\[ *[0-9]+\] */, "")
            if ($1 == name && $5 ~ /[1-9a-fA-F]/) found = 1
        }
        END { exit !found }
    ' <<< "$sections" || fail "Missing or empty $name"
done

segments=$("$readelf_command" -lW "$library")
loads=0
while read -r type offset address alignment; do
    (( alignment == 0x4000 )) || fail "Expected 16 KiB alignment for $type at $offset"
    (( (address - offset) % alignment == 0 )) || fail "Invalid $type mapping at $offset"
    loads=$((loads + 1))
done < <(awk '$1 == "LOAD" { print $1, $2, $3, $NF }' <<< "$segments")
(( loads > 0 )) || fail "Missing PT_LOAD segments"

printf 'APS2, 16 KiB PT_LOAD alignment, and unwind sections verified.\n'
