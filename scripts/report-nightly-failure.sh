#!/usr/bin/env bash
# Report a failed nightly run of the Lean workflow as a GitHub issue.
#
# Usage: report-nightly-failure.sh REPRODUCER_DIR
#
# Comments on the open issue this script created, if there is one, and opens one
# otherwise. REPRODUCER_DIR holds the documents on which the differential test
# disagreed; it may be empty or absent, as other steps can fail too. Reads
# GITHUB_REPOSITORY, GITHUB_RUN_ID, GITHUB_RUN_ATTEMPT, GITHUB_SHA and GH_TOKEN.
set -euo pipefail

title='Nightly Lean run failed'
reproducers="$1"
run="https://github.com/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID"
body="$(mktemp)"
trap 'rm -f "$body"' EXIT

{
  echo "[Run $GITHUB_RUN_ID]($run) failed on $GITHUB_SHA. Failed steps:"
  echo
  if steps="$(gh api --paginate "repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/attempts/$GITHUB_RUN_ATTEMPT/jobs" \
    --jq '.jobs[].steps[]? | select(.conclusion == "failure" or .conclusion == "cancelled") | "- " + .name')"; then
    echo "$steps"
  else
    echo "Could not retrieve failed steps. See the [run logs]($run)."
  fi
  if [ -d "$reproducers" ]; then
    find "$reproducers" -type f -name '*.esm' | sort | while read -r file; do
      echo
      echo "The generated model on which the participants disagree, as shrunk (\`$(basename "$file")\`):"
      echo
      if [ "$(wc -c < "$file")" -le 25000 ]; then
        echo '````json'
        cat "$file"
        echo
        echo '````'
      else
        echo "It is too long to show here. Download it from the run's artifacts."
      fi
    done
  fi
  echo
  echo "Each night draws new models from its run ID, so a later run that passes does not show that the cause is fixed. Save scalar models under \`tests/differential/scalar/\` and shaped models under \`tests/differential/shaped/\` with the fix, and every run replays it (\`scripts/difftest/README.md\`)."
} > "$body"

open="$(gh issue list --repo "$GITHUB_REPOSITORY" --state open --author 'app/github-actions' --limit 100 \
  --json number,title --jq "[.[] | select(.title == \"$title\") | .number] | min // empty")"
if [ -n "$open" ]; then
  gh issue comment "$open" --repo "$GITHUB_REPOSITORY" --body-file "$body"
else
  gh issue create --repo "$GITHUB_REPOSITORY" --title "$title" --label bug --body-file "$body"
fi
