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

  select_download() {
    # Parse the release JSON using the awk provided by Linux and macOS.
    LC_ALL=C awk -v os="$release_os" -v arch="$release_arch" -v package="$package_type" \
      -v version="${tag#v}" -v base="$asset_url/" -v legacy="$asset" '
      function invalid() { exit 1 }

      function string_value(raw,    text, ch, hex, code, n) {
        while (match(raw, /\\/)) {
          text = text substr(raw, 1, RSTART - 1)
          raw = substr(raw, RSTART + 1)
          ch = substr(raw, 1, 1)
          if (ch == "u") {
            hex = tolower(substr(raw, 2, 4))
            code = 0
            for (n = 1; n <= 4; n++)
              code = 16 * code + index("0123456789abcdef", substr(hex, n, 1)) - 1
            # Only printable ASCII can occur in the fields used for downloads.
            text = text (code >= 32 && code <= 126 ? sprintf("%c", code) : "\\u" hex)
            raw = substr(raw, 6)
          } else {
            text = text (ch == "\"" || ch == "/" || ch == "\\" ? ch : "\\" ch)
            raw = substr(raw, 2)
          }
        }
        return text raw
      }

      function advance(    ch, count) {
        sub(/^[ \t\r\n]+/, "", input)
        value = ""
        if (input == "") { token = "end"; return }
        ch = substr(input, 1, 1)
        if (index("{}[],:", ch)) {
          token = ch
          input = substr(input, 2)
          return
        }
        if (match(input, /^"([^"\\[:cntrl:]]|\\["\\\/bfnrt]|\\u[0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F])*"/)) {
          token = "string"
          count = RLENGTH
          value = string_value(substr(input, 2, count - 2))
        } else if (match(input, /^-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?/)) {
          token = "number"
          count = RLENGTH
          value = substr(input, 1, count)
        } else if (match(input, /^(true|false|null)/)) {
          token = "literal"
          count = RLENGTH
        } else invalid()
        input = substr(input, count + 1)
      }

      function take(want) {
        if (token != want) invalid()
        advance()
      }

      function skip(depth) {
        if (depth > 64) invalid()
        if (token == "{") object("ignore", depth)
        else if (token == "[") array(0, depth)
        else if (token == "string" || token == "number" || token == "literal") advance()
        else invalid()
      }

      function object(scope, depth,    key) {
        take("{")
        if (token != "}") {
          while (1) {
            key = value
            take("string")
            take(":")
            if (scope == "root" && (key == "schema_version" || key == "version" || key == "artifacts" || key == legacy)) {
              if (key in root_type) invalid()
              root_type[key] = token
              root[key] = value
              if (key == "artifacts") array(1, depth + 1)
              else skip(depth + 1)
            } else if (scope == "asset" && key ~ /^(os|arch|type|url|sha256|size_bytes)$/) {
              if (key in asset_type) invalid()
              asset_type[key] = token
              fields[key] = value
              skip(depth + 1)
            } else skip(depth + 1)
            if (token != ",") break
            advance()
          }
        }
        take("}")
      }

      function read_asset(depth,    key, name) {
        for (key in asset_type) { delete asset_type[key]; delete fields[key] }
        object("asset", depth)
        if (fields["os"] != os || fields["arch"] != arch || fields["type"] != package) return

        url = fields["url"]
        hash = fields["sha256"]
        size = fields["size_bytes"]
        name = substr(url, length(base) + 1)
        if (++matches != 1 || asset_type["url"] != "string" || index(url, base) != 1 ||
            name !~ /^[A-Za-z0-9][A-Za-z0-9._-]*$/ || asset_type["sha256"] != "string" ||
            length(hash) != 64 || hash !~ /^[0-9a-f]+$/ || asset_type["size_bytes"] != "number" ||
            size !~ /^[1-9][0-9]*$/ || size + 0 > 536870912) invalid()
      }

      function array(assets, depth) {
        take("[")
        if (token != "]") {
          while (1) {
            if (assets) read_asset(depth + 1)
            else skip(depth + 1)
            if (token != ",") break
            advance()
          }
        }
        take("]")
      }

      { input = input $0 "\n" }
      END {
        advance()
        object("root", 0)
        if (token != "end") invalid()
        if ("schema_version" in root_type) {
          if (root_type["schema_version"] != "number" || root["schema_version"] !~ /^1$/ ||
              root_type["version"] != "string" || root["version"] != version || matches != 1) invalid()
        } else {
          if ("artifacts" in root_type || root_type[legacy] != "string") invalid()
          url = base legacy
          hash = tolower(root[legacy])
          if (length(hash) != 64 || hash !~ /^[0-9a-f]+$/) invalid()
        }
        printf "%s\t%s\t%s\n", url, hash, size
      }
    ' "$manifest"
  }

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
          arm64) release_arch=arm64 ;;
          x86_64) release_arch=amd64 ;;
          *) fail "Unsupported macOS architecture: $arch" ;;
        esac
        release_os=macos
        package_type=macos-app-zip
        extension=app.zip
        ;;
      Linux)
        case "$arch" in
          x86_64) release_arch=amd64 ;;
          aarch64)
            if [[ "$(getconf LONG_BIT 2>/dev/null || true)" == 32 ]]; then
              release_arch=armv7
            else
              release_arch=arm64
            fi
            ;;
          armv7l|armv8l) release_arch=armv7 ;;
          *) fail "Unsupported Linux architecture: $arch" ;;
        esac
        release_os=linux
        package_type=binary
        extension=bin
        ;;
      *) fail "Unsupported operating system: $os" ;;
    esac

    command -v curl >/dev/null || fail 'curl is required to download FFF.'

    # Ignore local curl settings and allow only HTTPS, including asset redirects.
    github_curl() {
      curl -q --fail --silent --show-error --proto '=https' --proto-redir '=https' \
        --connect-timeout 15 --max-time 600 --retry 2 --retry-max-time 600 --max-redirs 8 "$@"
    }

    # Read GitHub's latest-release redirect once. Pin both downloads to its tag
    # so publishing another release mid-install cannot mix their versions.
    release_page=$(github_curl --head --output /dev/null --write-out '%{redirect_url}' \
      "$release_url/latest") || fail 'Could not resolve the latest published release.'
    tag=${release_page#"$release_url/tag/"}
    [[ "$release_page" == "$release_url/tag/$tag" && "$tag" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] ||
      fail 'GitHub did not return an expected release tag.'
    asset_url="$release_url/download/$tag"

    download_dir=$(mktemp -d)

    manifest="$download_dir/checksum.json"
    status=$(github_curl --no-fail --location --max-filesize 262144 --output "$manifest" --write-out '%{http_code}' \
      "$asset_url/checksum.json") || fail 'Could not download the release checksums.'
    legacy_asset="fff_${release_os}_${release_arch}.$extension"
    case "$status" in
      200) asset="fff_${tag}_${legacy_asset#fff_}" ;;
      404)
        asset=$legacy_asset
        github_curl --location --max-filesize 262144 --output "$manifest" "$asset_url/checksums.json"
        ;;
      *) fail "Could not download the release checksums (HTTP $status)." ;;
    esac
    [[ $(wc -c < "$manifest") -le 262144 ]] || fail 'The release manifest is too large.'

    entry=$(select_download) || fail "Invalid manifest or missing $release_os/$release_arch $package_type release asset."
    IFS=$'\t' read -r url expected size <<< "$entry"
    download_limit=${size:-536870912}

    binary="$download_dir/payload.$extension"
    github_curl --location --max-filesize "$download_limit" --output "$binary" "$url"
    actual_size=$(wc -c < "$binary")
    [[ $actual_size -le $download_limit && ( -z "$size" || $actual_size -eq $size ) ]] || fail 'Release download size mismatch.'
    if [[ "$os" == Darwin ]]; then
      digest=$(shasum -a 256 < "$binary")
    else
      digest=$(sha256sum < "$binary")
    fi
    [[ "${digest%% *}" == "$expected" ]] || fail 'Release download SHA-256 mismatch.'

    # Preserve the bundle signature and any stapled notarization ticket.
    if [[ "$os" == Darwin ]]; then
      mkdir -- "$download_dir/macos"
      ditto -x -k "$binary" "$download_dir/macos"
      set -- "$download_dir/macos/"*.app
      [[ $# == 1 && -d "$1" && ! -L "$1" && -x "$1/Contents/MacOS/fff" ]] || fail 'Expected one FFF app bundle.'
      mac_bundle=$1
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
  if [[ -n "$tag" ]]; then
    printf 'quick-install-v1\n' > "$stage_dir/installation"
    mv -f -- "$stage_dir/installation" "$bin_dir/.fff-installation"
  else
    rm -f -- "$bin_dir/.fff-installation"
  fi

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

  offer_system_symlink() {
    local source="$bin_dir/fff" destination=/usr/local/bin/fff answer
    if [[ -L "$destination" && "$(readlink "$destination")" == "$source" ]]; then
      printf 'FFF symlink already configured at %s.\n' "$destination"
      return
    fi
    if [[ -e "$destination" || -L "$destination" ]]; then
      printf 'Skipped optional symlink because %s already exists.\n' "$destination"
      return
    fi

    # Read from the terminal even when the installer itself comes from curl.
    if ! { exec 3<>/dev/tty; } 2>/dev/null; then
      printf 'Skipped optional symlink because no interactive terminal is available.\n'
      return
    fi
    while true; do
      printf 'Create %s -> %s so sudo can find FFF? [y/N] ' "$destination" "$source" >&3
      if ! IFS= read -r answer <&3; then
        answer=
      fi
      case "$answer" in
        y|Y|yes|YES|j|J|ja|JA) break ;;
        ''|n|N|no|NO|nein|NEIN)
          exec 3>&-
          return
          ;;
        *) printf 'Please answer yes or no.\n' >&3 ;;
      esac
    done
    exec 3>&-

    if [[ $EUID -eq 0 ]]; then
      if ! { mkdir -p -- /usr/local/bin && ln -s "$source" /usr/local/bin/; }; then
        printf 'FFF install: Could not create the optional symlink at %s.\n' "$destination" >&2
        return
      fi
    else
      if ! command -v sudo >/dev/null; then
        printf 'FFF install: Creating %s requires sudo.\n' "$destination" >&2
        return
      fi
      if ! { sudo mkdir -p -- /usr/local/bin && sudo ln -s "$source" /usr/local/bin/; }; then
        printf 'FFF install: Could not create the optional symlink at %s.\n' "$destination" >&2
        return
      fi
    fi
    printf 'Created %s -> %s.\n' "$destination" "$source"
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
  offer_system_symlink
}
