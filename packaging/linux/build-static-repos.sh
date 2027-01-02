#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: build-static-repos.sh \
  --assets-dir <dir> \
  --out-dir <dir> \
  --base-url <url> \
  --version <version> \
  [--repo-url <github-repo-url>] \
  [--ephemeral-test-key]

Environment variables (required unless --ephemeral-test-key is set):
  GPG_PRIVATE_KEY  ASCII-armored GPG private signing key
  GPG_PASSPHRASE   Optional passphrase for the GPG private signing key
EOF
}

ASSETS_DIR=""
OUT_DIR=""
BASE_URL=""
VERSION=""
REPO_URL="https://github.com/nguyen-nbtk05/Torii"
EPHEMERAL_TEST_KEY="false"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --assets-dir)
      ASSETS_DIR="${2:-}"
      shift 2
      ;;
    --out-dir)
      OUT_DIR="${2:-}"
      shift 2
      ;;
    --base-url)
      BASE_URL="${2:-}"
      shift 2
      ;;
    --version)
      VERSION="${2:-}"
      shift 2
      ;;
    --repo-url)
      REPO_URL="${2:-}"
      shift 2
      ;;
    --ephemeral-test-key)
      EPHEMERAL_TEST_KEY="true"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if [[ -z "${ASSETS_DIR}" || -z "${OUT_DIR}" || -z "${BASE_URL}" || -z "${VERSION}" ]]; then
  echo "Missing required arguments." >&2
  usage >&2
  exit 1
fi

BASE_URL="${BASE_URL%/}"
REPO_URL="${REPO_URL%/}"

if [[ ! "${BASE_URL}" =~ ^https?://[^[:space:]\"\'\<\>]+$ ]]; then
  echo "Invalid --base-url: ${BASE_URL}" >&2
  exit 1
fi

if [[ ! "${REPO_URL}" =~ ^https?://[^[:space:]\"\'\<\>]+$ ]]; then
  echo "Invalid --repo-url: ${REPO_URL}" >&2
  exit 1
fi

if [[ ! -d "${ASSETS_DIR}" ]]; then
  echo "Assets directory does not exist: ${ASSETS_DIR}" >&2
  exit 1
fi

for tool in gpg gpgconf rpmsign rpm createrepo_c dpkg-scanpackages apt-ftparchive gzip awk; do
  if ! command -v "${tool}" >/dev/null 2>&1; then
    echo "Required tool not found in PATH: ${tool}" >&2
    exit 1
  fi
done

shopt -s nullglob
DEB_FILES=("${ASSETS_DIR}"/*.deb)
RPM_FILES=("${ASSETS_DIR}"/*.rpm)
shopt -u nullglob

if [[ ${#DEB_FILES[@]} -eq 0 ]]; then
  echo "No .deb packages found in ${ASSETS_DIR}" >&2
  exit 1
fi

if [[ ${#RPM_FILES[@]} -eq 0 ]]; then
  echo "No .rpm packages found in ${ASSETS_DIR}" >&2
  exit 1
fi

html_escape() {
  local value="$1"
  value="${value//&/&amp;}"
  value="${value//</&lt;}"
  value="${value//>/&gt;}"
  value="${value//\"/&quot;}"
  value="${value//\'/&#39;}"
  printf '%s' "${value}"
}

WORKDIR="$(mktemp -d)"
export GNUPGHOME="${WORKDIR}/gnupg"
mkdir -p "${GNUPGHOME}"
chmod 700 "${WORKDIR}" "${GNUPGHOME}"

cleanup() {
  gpgconf --kill gpg-agent >/dev/null 2>&1 || true
  rm -rf "${WORKDIR}"
}
trap cleanup EXIT

printf 'allow-loopback-pinentry\n' > "${GNUPGHOME}/gpg-agent.conf"
chmod 600 "${GNUPGHOME}/gpg-agent.conf"
gpgconf --launch gpg-agent

PASS_FILE=""
if [[ "${EPHEMERAL_TEST_KEY}" == "true" ]]; then
  PASS_FILE="${WORKDIR}/passphrase"
  umask 077
  printf '%s' "torii-ci-ephemeral-signing-passphrase" > "${PASS_FILE}"
  umask 022
  cat > "${WORKDIR}/ephemeral-key.batch" <<'EOF'
Key-Type: RSA
Key-Length: 3072
Name-Real: Torii CI Test Signing Key
Name-Email: ci-test@torii.invalid
Expire-Date: 1d
Passphrase: torii-ci-ephemeral-signing-passphrase
%commit
EOF
  gpg --batch --pinentry-mode loopback --generate-key "${WORKDIR}/ephemeral-key.batch"
else
  if [[ -z "${GPG_PRIVATE_KEY:-}" ]]; then
    echo "GPG_PRIVATE_KEY environment variable is empty." >&2
    exit 1
  fi
  if [[ -n "${GPG_PASSPHRASE:-}" ]]; then
    PASS_FILE="${WORKDIR}/passphrase"
    umask 077
    printf '%s' "${GPG_PASSPHRASE}" > "${PASS_FILE}"
    umask 022
    printf '%s\n' "${GPG_PRIVATE_KEY}" | gpg --batch --pinentry-mode loopback --passphrase-file "${PASS_FILE}" --import
  else
    printf '%s\n' "${GPG_PRIVATE_KEY}" | gpg --batch --pinentry-mode loopback --import
  fi
fi

KEY_FPR="$(gpg --batch --list-secret-keys --with-colons | awk -F: '
  $1 == "sec" { in_sec = 1; next }
  in_sec && $1 == "fpr" { print $10; exit }
')"

if [[ -z "${KEY_FPR}" ]]; then
  echo "Failed to resolve GPG signing key fingerprint." >&2
  exit 1
fi

gpg_sign() {
  if [[ -n "${PASS_FILE}" ]]; then
    gpg --batch --yes --pinentry-mode loopback --passphrase-file "${PASS_FILE}" \
      --local-user "${KEY_FPR}" "$@"
  else
    gpg --batch --yes --pinentry-mode loopback \
      --local-user "${KEY_FPR}" "$@"
  fi
}

rm -rf "${OUT_DIR}"
mkdir -p \
  "${OUT_DIR}/apt/pool/main" \
  "${OUT_DIR}/apt/dists/stable/main/binary-amd64" \
  "${OUT_DIR}/rpm/Packages"
: > "${OUT_DIR}/.nojekyll"

gpg --batch --yes --armor --export "${KEY_FPR}" > "${OUT_DIR}/pubkey.gpg"
if [[ ! -s "${OUT_DIR}/pubkey.gpg" ]]; then
  echo "Exported GPG public key is empty." >&2
  exit 1
fi

# --- Build and sign APT repository ---
cp "${DEB_FILES[@]}" "${OUT_DIR}/apt/pool/main/"

(
  cd "${OUT_DIR}/apt"
  dpkg-scanpackages --arch amd64 --multiversion pool/main > dists/stable/main/binary-amd64/Packages
  gzip -9nc dists/stable/main/binary-amd64/Packages > dists/stable/main/binary-amd64/Packages.gz
)

if [[ ! -s "${OUT_DIR}/apt/dists/stable/main/binary-amd64/Packages" ]]; then
  echo "Generated APT Packages index is empty." >&2
  exit 1
fi

while IFS= read -r relpath; do
  if [[ ! -f "${OUT_DIR}/apt/${relpath}" ]]; then
    echo "APT Packages index references missing file: ${relpath}" >&2
    exit 1
  fi
done < <(awk '/^Filename: / { print $2 }' "${OUT_DIR}/apt/dists/stable/main/binary-amd64/Packages")

(
  cd "${OUT_DIR}/apt/dists/stable"
  apt-ftparchive \
    -o APT::FTPArchive::Release::Origin="Torii" \
    -o APT::FTPArchive::Release::Label="Torii" \
    -o APT::FTPArchive::Release::Suite="stable" \
    -o APT::FTPArchive::Release::Codename="stable" \
    -o APT::FTPArchive::Release::Architectures="amd64" \
    -o APT::FTPArchive::Release::Components="main" \
    -o APT::FTPArchive::Release::Description="Torii APT Repository" \
    release . > "${WORKDIR}/Release"
)
mv "${WORKDIR}/Release" "${OUT_DIR}/apt/dists/stable/Release"

gpg_sign --digest-algo SHA512 --clearsign \
  -o "${OUT_DIR}/apt/dists/stable/InRelease" \
  "${OUT_DIR}/apt/dists/stable/Release"
gpg_sign --digest-algo SHA512 --detach-sign --armor \
  -o "${OUT_DIR}/apt/dists/stable/Release.gpg" \
  "${OUT_DIR}/apt/dists/stable/Release"

# --- Build and sign RPM repository ---
cp "${RPM_FILES[@]}" "${OUT_DIR}/rpm/Packages/"

if [[ -n "${PASS_FILE}" ]]; then
  RPM_GPG_EXTRA_ARGS="--pinentry-mode loopback --passphrase-file ${PASS_FILE}"
else
  RPM_GPG_EXTRA_ARGS="--pinentry-mode loopback"
fi

for rpm_file in "${OUT_DIR}/rpm/Packages/"*.rpm; do
  rpmsign \
    --define "_signature gpg" \
    --define "_gpg_path ${GNUPGHOME}" \
    --define "_gpg_name ${KEY_FPR}" \
    --define "_gpg_digest_algo sha256" \
    --define "_gpg_sign_cmd_extra_args ${RPM_GPG_EXTRA_ARGS}" \
    --addsign "${rpm_file}"
done

createrepo_c --database --checksum sha256 "${OUT_DIR}/rpm"

gpg_sign --digest-algo SHA256 --detach-sign --armor \
  -o "${OUT_DIR}/rpm/repodata/repomd.xml.asc" \
  "${OUT_DIR}/rpm/repodata/repomd.xml"

cat > "${OUT_DIR}/rpm/torii.repo" <<EOF
[torii]
name=Torii SSH Client
baseurl=${BASE_URL}/rpm
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=${BASE_URL}/pubkey.gpg
EOF

# --- Generate minimal landing page ---
SAFE_VERSION="$(html_escape "${VERSION}")"
SAFE_BASE_URL="$(html_escape "${BASE_URL}")"
SAFE_REPO_URL="$(html_escape "${REPO_URL}")"

cat > "${OUT_DIR}/index.html" <<EOF
<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Torii Linux Package Repositories</title>
  <style>
    :root {
      color-scheme: light dark;
      --bg: #f6f4f0;
      --card: #ffffff;
      --border: #e2ddd4;
      --text: #1c1917;
      --muted: #57534e;
      --accent: #d0321b;
      --code-bg: #1e1b19;
      --code-text: #f5f2ed;
    }
    @media (prefers-color-scheme: dark) {
      :root {
        --bg: #181715;
        --card: #22201d;
        --border: #34312d;
        --text: #f5f2ed;
        --muted: #a8a29e;
        --accent: #f14e38;
        --code-bg: #121110;
        --code-text: #f5f2ed;
      }
    }
    body {
      margin: 0;
      padding: 2.5rem 1.25rem;
      font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
      background: var(--bg);
      color: var(--text);
      line-height: 1.6;
    }
    main {
      max-width: 780px;
      margin: 0 auto;
    }
    .badge {
      display: inline-block;
      padding: 0.15rem 0.55rem;
      border-radius: 999px;
      background: color-mix(in srgb, var(--accent) 14%, transparent);
      color: var(--accent);
      font-weight: 600;
      font-size: 0.85rem;
      vertical-align: middle;
      margin-left: 0.5rem;
    }
    .card {
      background: var(--card);
      border: 1px solid var(--border);
      border-radius: 12px;
      padding: 1.25rem 1.5rem;
      margin-top: 1.25rem;
    }
    h1 { margin: 0 0 0.5rem; font-size: 1.75rem; }
    h2 { margin: 0 0 0.75rem; font-size: 1.15rem; }
    p { margin: 0.4rem 0; color: var(--muted); }
    pre {
      margin: 0.75rem 0 0;
      padding: 1rem;
      border-radius: 8px;
      background: var(--code-bg);
      color: var(--code-text);
      overflow-x: auto;
      font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
      font-size: 0.88rem;
      line-height: 1.5;
    }
    a { color: var(--accent); text-decoration: none; }
    a:hover { text-decoration: underline; }
    ul { margin: 0.6rem 0 0; padding-left: 1.25rem; color: var(--muted); }
  </style>
</head>
<body>
  <main>
    <h1>Torii Linux Repositories <span class="badge">v${SAFE_VERSION}</span></h1>
    <p>Signed APT (Debian 13+ / Ubuntu 24.04+) and RPM (Fedora 40+ / RHEL 10+) package repositories for <a href="${SAFE_REPO_URL}">Torii</a> (x86_64, glibc 2.39+).</p>

    <section class="card">
      <h2>Debian 13+ / Ubuntu 24.04+ (APT)</h2>
      <pre><code>sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL ${SAFE_BASE_URL}/pubkey.gpg | sudo gpg --dearmor --yes -o /etc/apt/keyrings/torii.gpg &amp;&amp; sudo chmod a+r /etc/apt/keyrings/torii.gpg
echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/torii.gpg] ${SAFE_BASE_URL}/apt stable main" | sudo tee /etc/apt/sources.list.d/torii.list &gt; /dev/null
sudo apt update &amp;&amp; sudo apt install torii</code></pre>
    </section>

    <section class="card">
      <h2>Fedora 40+ / RHEL 10+ (DNF / RPM)</h2>
      <pre><code>sudo rpm --import ${SAFE_BASE_URL}/pubkey.gpg
sudo curl -fsSL ${SAFE_BASE_URL}/rpm/torii.repo -o /etc/yum.repos.d/torii.repo
sudo dnf install torii</code></pre>
    </section>

    <section class="card">
      <h2>Direct Files</h2>
      <ul>
        <li>GPG public key: <a href="${SAFE_BASE_URL}/pubkey.gpg">pubkey.gpg</a></li>
        <li>RPM repo file: <a href="${SAFE_BASE_URL}/rpm/torii.repo">rpm/torii.repo</a></li>
        <li>Standalone downloads (AppImage, .deb, .rpm, .tar.gz, Windows .zip): <a href="${SAFE_REPO_URL}/releases">GitHub Releases</a></li>
      </ul>
    </section>
  </main>
</body>
</html>
EOF

# --- Cryptographic verification of generated repositories ---
gpg --batch --verify "${OUT_DIR}/apt/dists/stable/InRelease"
gpg --batch --verify "${OUT_DIR}/apt/dists/stable/Release.gpg" "${OUT_DIR}/apt/dists/stable/Release"
gpg --batch --verify "${OUT_DIR}/rpm/repodata/repomd.xml.asc" "${OUT_DIR}/rpm/repodata/repomd.xml"

RPMDB_DIR="${WORKDIR}/rpmdb"
mkdir -p "${RPMDB_DIR}"
rpm --dbpath "${RPMDB_DIR}" --import "${OUT_DIR}/pubkey.gpg"
for rpm_file in "${OUT_DIR}/rpm/Packages/"*.rpm; do
  check_out="$(rpm --dbpath "${RPMDB_DIR}" --checksig "${rpm_file}")"
  echo "${check_out}"
  if [[ "${check_out}" != *"digests signatures OK"* ]]; then
    echo "RPM signature verification failed for ${rpm_file}" >&2
    exit 1
  fi
done

echo "Built and cryptographically verified static APT and RPM repositories in ${OUT_DIR}."
