# Invoked via sh -ec. Hold the directory lock while the Rust client merges.
umask 077
export LC_ALL=C
mode=$1 block=$2
cd "$HOME"
test ! -L .ssh
if ! test -d .ssh && test "$mode" = check; then
    echo "CONFIG 0"
    read -r op bytes
    test "$op" = preview
    echo OK
    exit 0
fi
mkdir -p .ssh
cd .ssh
test "$(stat -c %u .)" = "$(id -u)"
test -z "$(find . -maxdepth 0 -perm /022 -print)"
exec 9<.
flock -w 15 9
validate() {
    test ! -L config
    if test -e config; then
        test -f config && test "$(stat -c %u config)" = "$(id -u)" || exit 1
    fi
}
validate
old=/dev/null
if test -f config; then old=config; fi
# Snapshot once. The sentinel preserves trailing newlines in command substitution.
test "$(wc -c < "$old")" -le 8388608
snapshot=$(cat "$old" && printf .)
snapshot=${snapshot%.}
echo "CONFIG ${#snapshot}"
printf '%s' "$snapshot"
read -r op bytes
case "$op" in
    preview) test "$mode" = check; echo OK; exit 0 ;;
    unchanged) stage=config ;;
    update)
        test "$mode" = apply
        tmp=$(mktemp -d .labencio.XXXXXXXX)
        trap 'rm -f "$tmp/config" "$tmp/original"; rmdir "$tmp"' EXIT
        stage=$tmp/config
        printf '%s' "$snapshot" > "$tmp/original"
        cat > "$stage"
        test "$(wc -c < "$stage")" = "$bytes"
        ;;
    *) exit 1 ;;
esac
for name in $(printf '%s' "$block" | awk '$1=="Host"{print $2}'); do
    actual=$(timeout 8 ssh -G -F "$stage" "$name" 2>/dev/null)
    printf '%s\n' "$actual" | awk -v expected="$block" -v host="$name" '
        BEGIN {
            n=split(expected,lines,"\n")
            for(i=1;i<=n;i++) {
                split(lines[i],parts," ")
                if(parts[1]=="Host") active=(parts[2]==host)
                else if(active && length(parts[1])) want[tolower(parts[1])]=tolower(parts[2])
            }
        }
        $1 in want { if(tolower($2)!=want[$1]) exit 1; delete want[$1] }
        END {if(length(want)) exit 1}
    '
done
if test "$op" = update; then
    validate
    current=/dev/null
    if test -f config; then current=config; fi
    cmp -s "$tmp/original" "$current"
    if test -s "$tmp/original"; then
        backup=$(mktemp .labencio-backup-XXXXXXXX)
        cat "$tmp/original" > "$backup"
    fi
    mv -T "$stage" config
fi
echo OK
