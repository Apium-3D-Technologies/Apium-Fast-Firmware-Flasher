#!/usr/bin/env bash
# Bash parses this whole block before running it, even when piped from curl.
{
  set -euo pipefail
  umask 077

  fail() {
    printf 'FFF install: %s\n' "$*" >&2
    exit 1
  }

  download_dir=
  stage_dir=
  mac_bundle=
  app_stage=
  app_lock=
  cleanup() {
    if [[ -n "$download_dir" ]]; then
      rm -rf -- "$download_dir"
    fi
    if [[ -n "$stage_dir" ]]; then
      rm -rf -- "$stage_dir"
    fi
    if [[ -n "$app_stage" ]]; then
      rm -rf -- "$app_stage"
    fi
    if [[ -n "$app_lock" ]]; then
      rmdir -- "$app_lock"
    fi
  }
  trap cleanup EXIT

  download_release() {
    release_url=https://github.com/Apium-3D-Technologies/Apium-Fast-Firmware-Flasher/releases
    os=$(uname -s)
    arch=$(uname -m)

    # Choose the release asset for this OS and CPU. Under Rosetta, use the native build.
    case "$os" in
      Darwin)
        if [[ "$arch" == x86_64 && "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" == 1 ]]; then
          arch=arm64
        fi
        case "$arch" in
          arm64) asset=fff_macos_arm64.app.zip ;;
          x86_64) asset=fff_macos_amd64.app.zip ;;
          *) fail "Unsupported macOS architecture: $arch" ;;
        esac
        ;;
      Linux)
        case "$arch" in
          x86_64) asset=fff_linux_amd64.bin ;;
          aarch64)
            if [[ "$(getconf LONG_BIT 2>/dev/null || true)" == 32 ]]; then
              asset=fff_linux_armv7.bin
            else
              asset=fff_linux_arm64.bin
            fi
            ;;
          armv7l|armv8l) asset=fff_linux_armv7.bin ;;
          *) fail "Unsupported Linux architecture: $arch" ;;
        esac
        ;;
      *) fail "Unsupported operating system: $os" ;;
    esac

    command -v curl >/dev/null || fail 'curl is required to download FFF.'

    # Ignore local curl settings and allow only HTTPS, including asset redirects.
    github_curl() {
      curl -q --fail --silent --show-error --proto '=https' --proto-redir '=https' \
        --connect-timeout 15 --retry 2 "$@"
    }

    # Read GitHub's latest-release redirect once. Pin both downloads to its tag
    # so publishing another release mid-install cannot mix their versions.
    release_page=$(github_curl --head --output /dev/null --write-out '%{redirect_url}' \
      "$release_url/latest") || fail 'Could not resolve the latest published release.'
    tag=${release_page#"$release_url/tag/"}
    [[ "$release_page" == "$release_url/tag/$tag" && "$tag" =~ ^v[0-9][0-9A-Za-z.+-]*$ ]] ||
      fail 'GitHub did not return an expected release tag.'
    asset_url="$release_url/download/$tag"

    download_dir=$(mktemp -d)

    legacy_asset=$asset
    manifest="$download_dir/checksum.json"
    status=$(github_curl --no-fail --location --output "$manifest" --write-out '%{http_code}' \
      "$asset_url/checksum.json") || fail 'Could not download the release checksums.'
    case "$status" in
      200) asset="fff_${tag}_${asset#fff_}" ;;
      404) github_curl --location --output "$manifest" "$asset_url/checksums.json" ;;
      *) fail "Could not download the release checksums (HTTP $status)." ;;
    esac

    # The release workflow writes a flat JSON map with one filename and hash per
    # line. Require exactly one well-formed SHA-256 entry for the selected asset.
    expected=$(LC_ALL=C awk -F '"' -v asset="$asset" '
      $2 == asset {
        matches++
        if (NF != 5 || $1 !~ /^[[:blank:]]*$/ || $3 !~ /^[[:blank:]]*:[[:blank:]]*$/ ||
            $5 !~ /^,?[[:space:]]*$/ || length($4) != 64 || $4 ~ /[^[:xdigit:]]/) {
          invalid = 1
        }
        checksum = tolower($4)
      }
      END {
        if (matches != 1 || invalid) exit 1
        print checksum
      }
    ' "$manifest") || fail "Missing or invalid SHA-256 entry for $asset."

    binary="$download_dir/$asset"
    github_curl --location --output "$binary" "$asset_url/$asset"
    if [[ "$os" == Darwin ]]; then
      digest=$(shasum -a 256 < "$binary")
    else
      digest=$(sha256sum < "$binary")
    fi
    [[ "${digest%% *}" == "$expected" ]] || fail "SHA-256 mismatch for $asset."

    # Preserve the bundle signature and any stapled notarization ticket.
    if [[ "$os" == Darwin ]]; then
      mkdir -- "$download_dir/macos"
      ditto -x -k "$download_dir/$asset" "$download_dir/macos"
      mac_bundle="$download_dir/macos/${legacy_asset%.zip}"
      codesign --verify --strict "$mac_bundle" || fail 'The macOS bundle failed signature verification.'
    fi
  }

  if [[ ${1:-} == --local-binary ]]; then
    [[ $# == 2 && -f "$2" ]] || fail 'Pass the path to the built FFF executable.'
    binary=$2
    tag=
  else
    download_release
  fi

  # Stage the verified file on the destination filesystem for an atomic rename.
  bin_dir="$HOME/.local/bin"
  mkdir -p -- "$bin_dir"
  [[ ! -d "$bin_dir/fff" ]] || fail "$bin_dir/fff is a directory."
  stage_dir=$(mktemp -d "$bin_dir/.fff-install.XXXXXXXX")
  if [[ -n "$mac_bundle" ]]; then
    app_root="$HOME/Library/Application Support/fff/releases"
    mkdir -p -- "$app_root"
    app="$app_root/$expected-${mac_bundle##*/}"
    lock="$app_root/.fff-install.lock"
    mkdir -- "$lock" || fail 'Another macOS bundle installation is in progress.'
    app_lock=$lock
    if [[ ! -d "$app" ]]; then
      app_stage=$(mktemp -d "$app_root/.fff-install.XXXXXXXX")
      ditto "$mac_bundle" "$app_stage/${mac_bundle##*/}"
      mv -- "$app_stage/${mac_bundle##*/}" "$app"
    fi
    codesign --verify --strict "$app" || fail 'The installed macOS bundle failed signature verification.'
    if codesign -dv "$app" 2>&1 | grep -q 'Signature=adhoc'; then
      printf '%s\n' 'This community build has an ad-hoc signature. If Gatekeeper blocks it, review this app in System Settings > Privacy & Security > Open Anyway.'
    fi
    ln -s "$app/Contents/MacOS/fff" "$stage_dir/fff"
  else
    install -m 0755 "$binary" "$stage_dir/fff"
  fi
  mv -f -- "$stage_dir/fff" "$bin_dir/fff"

  # Add a guarded PATH entry once. Bash uses different startup files for
  # interactive and login shells. Fish uses a separate user configuration file.
  add_path_line() {
    local profile=$1 line=$2
    if [[ -e "$profile" && ! -f "$profile" ]]; then
      fail "Cannot update $profile because it is not a regular file."
    fi
    if [[ ! -f "$profile" ]] || ! grep -Fqx -- "$line" "$profile"; then
      printf '\n# FFF user binaries\n%s\n' "$line" >> "$profile"
    fi
  }

  path_line='case ":${PATH:-}:" in *":$HOME/.local/bin:"*) ;; *) export PATH="$HOME/.local/bin${PATH:+:$PATH}" ;; esac'
  login_shell=${SHELL:-/bin/sh}
  case "${login_shell##*/}" in
    bash)
      add_path_line "$HOME/.bashrc" "$path_line"
      for profile in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
        if [[ -r "$profile" || "$profile" == "$HOME/.profile" ]]; then
          add_path_line "$profile" "$path_line"
          break
        fi
      done
      ;;
    zsh)
      add_path_line "${ZDOTDIR:-$HOME}/.zshrc" "$path_line"
      ;;
    fish)
      fish_config="${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d"
      mkdir -p -- "$fish_config"
      add_path_line "$fish_config/fff-path.fish" 'contains -- "$HOME/.local/bin" $PATH; or set -gx PATH "$HOME/.local/bin" $PATH'
      ;;
    *)
      add_path_line "$HOME/.profile" "$path_line"
      ;;
  esac

  printf 'Installed FFF%s to %s/fff. Open a new terminal to load any PATH changes.\n' "${tag:+ $tag}" "$bin_dir"
}
