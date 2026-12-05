set -eu
path=$1
canonical=$(/usr/bin/readlink -e -- "$path")
[ "$canonical" = "$path" ] && [ -f "$path" ] && [ -r "$path" ]
mount=$(/usr/bin/findmnt --json --first-only --target "$path" --output TARGET,SOURCE,FSTYPE,FSROOT,OPTIONS)
target=$(/usr/bin/findmnt --noheadings --raw --first-only --target "$path" --output TARGET)
target=$(/usr/bin/printf '%b' "$target")
source=$(/usr/bin/findmnt --noheadings --raw --first-only --target "$path" --output SOURCE)
source=$(/usr/bin/printf '%b' "$source")
case "$source" in
  [a-zA-Z]:\\) ;;
  *) exit 1 ;;
esac
relative=$(/usr/bin/realpath --relative-to="$target" -- "$path")
case "$relative" in
  ''|.|..|../*|/*) exit 1 ;;
esac
tail=$(/usr/bin/printf '%s' "$relative" | /usr/bin/tr '/' '\\')
native="$source$tail"
forward=$(/usr/bin/wslpath -a -w "$path")
reverse=$(/usr/bin/wslpath -a -u "$native")
reverse=$(/usr/bin/readlink -e -- "$reverse")
original_identity=$(/usr/bin/stat -Lc '%d:%i:%s' -- "$path")
reverse_identity=$(/usr/bin/stat -Lc '%d:%i:%s' -- "$reverse")
[ "$original_identity" = "$reverse_identity" ]
/usr/bin/printf '%s\000' "$canonical" "$forward" "$native" "$reverse" "$original_identity" "$reverse_identity" "$target" "$source" "$mount"
