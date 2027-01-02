#!/usr/bin/env bash
# Exercise the reporter without contacting GitHub. Run from the repository root.
set -euo pipefail
work="$(mktemp -d)"
export work
trap 'rm -rf "$work"' EXIT
export GITHUB_REPOSITORY=owner/repo GITHUB_RUN_ID=42 GITHUB_RUN_ATTEMPT=2 GITHUB_SHA=abc

cat > "$work/gh" <<'GH'
#!/usr/bin/env bash
set -euo pipefail
case "$1 $2" in
  'api --paginate')
    [[ $3 == repos/owner/repo/actions/runs/42/attempts/2/jobs && $4 == --jq ]]
    [[ ! -f "$work/api-error" ]] || exit 1
    jq -r "$5" <<< '{"jobs":[{"steps":[{"name":"Build","conclusion":"failure"}]}]}'
    ;;
  'issue list')
    [[ $* == 'issue list --repo owner/repo --state open --author app/github-actions --limit 100 --json number,title --jq '* ]]
    jq -r "${!#}" "$work/issues"
    ;;
  'issue create'|'issue comment')
    echo "${*:1:$#-2}" >> "$work/actions"
    [[ ${*: -2:1} == --body-file ]]
    cp "${!#}" "$work/body"
    ;;
  *) exit 1 ;;
esac
GH
chmod +x "$work/gh"
export PATH="$work:$PATH"

echo '[{"number":1,"title":"Unrelated"}]' > "$work/issues"
mkdir -p "$work/reproducers/artifact"
echo '{"model":"example"}' > "$work/reproducers/artifact/scalar-difftest.esm"
echo '{"new": {"units/repeats:go": {"detail": "twice", "files": {"main.esm": {"esm": "2.8.0"}}}},
  "fixed": [], "known": ["Rust panics."]}' \
  > "$work/reproducers/artifact/outcomes.json"
scripts/report-nightly-failure.sh "$work/reproducers"
grep -Fxq '`units/repeats:go`: twice' "$work/body"
grep -Fxq '{"main.esm":{"esm":"2.8.0"}}' "$work/body"
grep -Fxq -- '- Rust panics.' "$work/body"
grep -Fxq -- '- Build' "$work/body"
grep -Fxq '{"model":"example"}' "$work/body"
grep -Fq 'scalar models under `tests/differential/scalar/`' "$work/body"
grep -Fq 'shaped models under `tests/differential/shaped/`' "$work/body"

echo '[{"number":8,"title":"Nightly Lean run failed"},{"number":3,"title":"Nightly Lean run failed"}]' > "$work/issues"
touch "$work/api-error"
scripts/report-nightly-failure.sh "$work/absent"
grep -Fq 'Could not retrieve failed steps' "$work/body"
grep -Fq 'https://github.com/owner/repo/actions/runs/42' "$work/body"
diff -u - "$work/actions" <<'EXPECTED'
issue create --repo owner/repo --title Nightly Lean run failed --label bug
issue comment 3 --repo owner/repo
EXPECTED
