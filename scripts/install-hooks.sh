#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Install a git pre-commit hook that runs scripts/check.sh.

set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
hook="$repo_root/.git/hooks/pre-commit"

cat >"$hook" <<'EOF'
#!/usr/bin/env bash
exec "$(git rev-parse --show-toplevel)/scripts/check.sh"
EOF
chmod +x "$hook"
echo "Installed pre-commit hook: $hook"
