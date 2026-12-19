#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for issue-cert.sh with stub edge-http and certbot commands that log their arguments.
set -euo pipefail

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly DATA_SCRIPT="$SCRIPT_DIR/issue-cert.sh"

work_dir="$(mktemp -d)"
trap 'rm -rf "$work_dir"' EXIT
failures=0

pass_if() {
  local name="$1"
  shift
  if "$@"; then
    echo "PASS: $name"
  else
    echo "FAIL: $name"
    failures=$((failures + 1))
  fi
}

# A fresh folder with a stub command that logs its arguments.
setup() {
  rm -rf "$work_dir/root"
  mkdir -p "$work_dir/root/config"
  cat > "$work_dir/stub.sh" <<'STUB'
#!/usr/bin/env bash
echo "$*" >> "$STUB_LOG"
STUB
  chmod +x "$work_dir/stub.sh"
  : > "$work_dir/log"
}

write_config() {
  # write_config <domain> [acme_webroot]
  {
    echo "domain = \"$1\""
    if [[ -n "${2:-}" ]]; then
      echo "acme_webroot = \"$2\""
    fi
  } > "$work_dir/root/config/edge.toml"
}

run_script() {
  env ISSUE_CERT_ROOT="$work_dir/root" ISSUE_CERT_EDGE_HTTP="$work_dir/stub.sh" \
    ISSUE_CERT_CERTBOT="$work_dir/stub.sh" ISSUE_CERT_SUDO="${ISSUE_CERT_SUDO-}" \
    STUB_LOG="$work_dir/log" \
    "$DATA_SCRIPT" "$@"
}

logged() {
  grep -qx -- "$1" "$work_dir/log"
}

not_logged() {
  ! grep -q -- "$1" "$work_dir/log"
}

# localhost makes the self-signed development certificate.
setup
write_config "localhost"
run_script > /dev/null
pass_if "localhost_makes_the_dev_certificate" \
  logged "--config $work_dir/root/config/edge.toml make-dev-certificate"

# A real domain runs certbot's webroot renewal for the login and game hosts.
setup
mkdir -p "$work_dir/webroot"
write_config "example.org" "$work_dir/webroot"
run_script > /dev/null
pass_if "real_domain_runs_certbot_webroot" \
  logged "certonly --webroot -w $work_dir/webroot -d login.example.org -d game.example.org"
pass_if "real_domain_does_not_make_a_dev_certificate" not_logged "make-dev-certificate"

# A normal user runs certbot through the root command (sudo); root runs it as is.
setup
mkdir -p "$work_dir/webroot"
write_config "example.org" "$work_dir/webroot"
ISSUE_CERT_SUDO="$work_dir/stub.sh" run_script > /dev/null
if [[ "$EUID" -eq 0 ]]; then
  pass_if "root_runs_certbot_as_is" \
    logged "certonly --webroot -w $work_dir/webroot -d login.example.org -d game.example.org"
else
  pass_if "a_normal_user_runs_certbot_as_root" \
    logged "$work_dir/stub.sh certonly --webroot -w $work_dir/webroot -d login.example.org -d game.example.org"
fi

# A missing root command is refused before certbot runs.
setup
mkdir -p "$work_dir/webroot"
write_config "example.org" "$work_dir/webroot"
status=0
ISSUE_CERT_SUDO="$work_dir/no-such-sudo" run_script > /dev/null 2>&1 || status=$?
if [[ "$EUID" -eq 0 ]]; then
  pass_if "root_needs_no_root_command" test "$status" -eq 0
else
  pass_if "missing_root_command_is_refused" test "$status" -eq 2
  pass_if "missing_root_command_runs_nothing" not_logged "certonly"
fi

# A real domain without acme_webroot is refused.
setup
write_config "example.org"
status=0
run_script > /dev/null 2>&1 || status=$?
pass_if "real_domain_without_webroot_is_refused" test "$status" -eq 2
pass_if "real_domain_without_webroot_runs_nothing" not_logged "certonly"

# A webroot folder that does not exist is refused.
setup
write_config "example.org" "$work_dir/does-not-exist"
status=0
run_script > /dev/null 2>&1 || status=$?
pass_if "missing_webroot_folder_is_refused" test "$status" -eq 2
pass_if "missing_webroot_runs_nothing" not_logged "certonly"

# A config without a domain is refused.
setup
echo "server_name = \"edge\"" > "$work_dir/root/config/edge.toml"
status=0
run_script > /dev/null 2>&1 || status=$?
pass_if "config_without_domain_is_refused" test "$status" -eq 2
pass_if "config_without_domain_runs_nothing" not_logged "make-dev-certificate"

# A missing config file is refused.
setup
status=0
run_script "$work_dir/root/config/missing.toml" > /dev/null 2>&1 || status=$?
pass_if "missing_config_is_refused" test "$status" -eq 2

if [[ "$failures" -gt 0 ]]; then
  echo "$failures issue-cert test(s) failed"
  exit 1
fi
echo "all issue-cert tests passed"
