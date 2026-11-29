# One line for each entry at or under the paths given: what it is, its mode, its owner, and for a file its size
# and checksum, for a link where it points, for a device its numbers. A time is printed only when it is the
# fixture's or a tar entry's (before 2020); anything newer is "now". A path that is not there says so.
# Run as root by /bin/sh (busybox) inside the container.
for top in "$@"; do
  if [ ! -e "$top" ] && [ ! -L "$top" ]; then
    echo "$top absent"
    continue
  fi
  find "$top" | sort | while IFS= read -r p; do
    set -- $(stat -c '%a %u:%g %Y %s %t,%T' "$p")
    when=$3
    [ "$when" -lt 1577836800 ] || when=now
    if [ -L "$p" ]; then
      echo "$p link $1 $2 $when -> $(readlink "$p")"
    elif [ -d "$p" ]; then
      echo "$p dir $1 $2 $when"
    elif [ -f "$p" ]; then
      echo "$p file $1 $2 $when size=$4 sum=$(cksum < "$p" | cut -d' ' -f1) links=$(stat -c %h "$p")"
    elif [ -p "$p" ]; then
      echo "$p fifo $1 $2 $when"
    elif [ -c "$p" ]; then
      echo "$p char $1 $2 $when dev=$5"
    elif [ -b "$p" ]; then
      echo "$p block $1 $2 $when dev=$5"
    else
      echo "$p other $1 $2 $when"
    fi
  done
done
