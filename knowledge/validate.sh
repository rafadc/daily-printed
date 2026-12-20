#!/bin/sh
# Check that every concept file in knowledge/ has the required frontmatter fields.
cd "$(dirname "$0")" || exit 1
status=0
for f in *.md; do
  [ "$f" = README.md ] && continue
  front=$(awk 'NR==1 && $0!="---" {exit} NR>1 && $0=="---" {exit} NR>1 {print}' "$f")
  for key in type title description tags importance timestamp; do
    printf '%s\n' "$front" | grep -q "^$key:" || { echo "$f: missing '$key'"; status=1; }
  done
done
exit $status
