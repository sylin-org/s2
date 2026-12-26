#!/bin/sh
set -eu

# Installs the S² (`s2`) binary into "$HOME/.s2/bin" and idempotently adds it to PATH.
# POSIX /bin/sh compatible (works on Linux, Alpine/BusyBox, and stock FreeBSD).
# Usage: ./scripts/install.sh [--skip-build] [--binary <path>] [--install-dir <dir>]

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(CDPATH= cd -- "${SCRIPT_DIR}/.." && pwd)"
INSTALL_DIR="${HOME}/.s2/bin"
BINARY_PATH=""
SKIP_BUILD=0

while [ $# -gt 0 ]; do
  case "$1" in
    --skip-build) SKIP_BUILD=1; shift ;;
    --binary) BINARY_PATH="$2"; shift 2 ;;
    --install-dir) INSTALL_DIR="$2"; shift 2 ;;
    -h|--help)
      echo "Usage: ./scripts/install.sh [--skip-build] [--binary <path>] [--install-dir <dir>]"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

if [ -z "${BINARY_PATH}" ]; then
  if [ "${SKIP_BUILD}" -eq 0 ]; then
    if [ ! -d "${REPO_ROOT}/../LinqR/core/linqr" ]; then
      echo "error: sibling '../LinqR' workspace not found next to '${REPO_ROOT}'." >&2
      echo "Clone it first: git clone https://github.com/sylin-org/LinqR.git \"${REPO_ROOT}/../LinqR\"" >&2
      exit 1
    fi
    echo "Building S² release binary..."
    (cd "${REPO_ROOT}" && cargo build --release -p s2-cli)
  fi
  BINARY_PATH="${REPO_ROOT}/target/release/s2"
fi

if [ ! -f "${BINARY_PATH}" ]; then
  echo "error: binary not found at '${BINARY_PATH}'" >&2
  exit 1
fi

mkdir -p "${INSTALL_DIR}"
cp -f "${BINARY_PATH}" "${INSTALL_DIR}/s2"
chmod +x "${INSTALL_DIR}/s2"
echo "Installed: ${INSTALL_DIR}/s2"

EXPORT_LINE='export PATH="$HOME/.s2/bin:$PATH"'
ADDED_RC=""
for rc in "${HOME}/.bashrc" "${HOME}/.zshrc" "${HOME}/.profile"; do
  if [ -f "${rc}" ]; then
    if ! grep -Fq '.s2/bin' "${rc}"; then
      printf '\n# S² Semantic Substrate\n%s\n' "${EXPORT_LINE}" >> "${rc}"
      ADDED_RC="${ADDED_RC} ${rc}"
    fi
  fi
done

if [ -n "${ADDED_RC}" ]; then
  echo "Added ${INSTALL_DIR} to PATH in:${ADDED_RC}"
else
  echo "PATH already configured (or add manually: ${EXPORT_LINE})"
fi

echo ""
echo "Ready! Open a new shell (or run '${EXPORT_LINE}') then:"
echo "  s2 launch       # start S² console & open in browser"
echo "  s2 doctor       # instant host health audit"
echo "  s2 lan cards    # zero-TCP LAN fleet discovery"
