# T3Usage

[![CI](https://github.com/hu553in/t3-usage/actions/workflows/ci.yml/badge.svg)](https://github.com/hu553in/t3-usage/actions/workflows/ci.yml)

T3Usage is a macOS menu bar app that shows live usage limits from your local
[T3 Code](https://t3.codes) server. Click the menu bar icon to open the limits popover, where you
can refresh limits, toggle **Launch at Login** in settings (off by default), or quit the app.

<p align="center">
  <a href="assets/screenshots/popover.svg"><img src="assets/screenshots/popover.svg" alt="T3Usage macOS menu bar popover showing sample usage limits for Codex, Antigravity, and Claude" width="579"></a>
</p>

## Install

Install on Apple silicon (macOS 13 or later) with [Homebrew](https://brew.sh):

```bash
brew install --cask hu553in/tap/t3-usage
```

You can also download `T3Usage-macos-arm64.zip` from a
[release](https://github.com/hu553in/t3-usage/releases). To build from source on macOS 13 or later,
install the Xcode Command Line Tools, [stable Rust](https://www.rust-lang.org/tools/install), and
[cargo-about](https://github.com/EmbarkStudios/cargo-about):

```bash
git clone https://github.com/hu553in/t3-usage.git
cd t3-usage
make build
```

For manual installs, move `T3Usage.app` to **Applications**. Open it while T3 Code is running. On
first launch, T3Usage creates a read-only (`orchestration:read`) local session token using
`~/.t3/bin/t3` and caches it in `~/Library/Application Support/T3Usage/session.json`.

T3Usage is ad hoc signed and not notarized. If macOS blocks it, remove the download quarantine and
open it again:

```bash
xattr -dr com.apple.quarantine /Applications/T3Usage.app
```

## How it works

T3Usage finds the running local T3 Code server through `~/.t3/userdata/server-runtime.json` (or
`$T3CODE_HOME`) and receives limit updates from it over WebSocket. It needs no provider credentials.
**Refresh** asks T3 Code to refresh its providers, or reconnects if the connection is down.

## Development

Install Git, Make, Rust through rustup, Bun, and Homebrew, then install the check tools:

```bash
rustup component add rustfmt clippy llvm-tools
brew install cargo-audit cargo-about cargo-llvm-cov shfmt shellcheck lefthook actionlint
make check
```

Run `make check-static` to skip the vulnerability audit, license check, and tests. Append `-fix` to
either target to apply fixes first. For optional Git hooks, install Cocogitto (`cog`) and run
`lefthook install`. Run `make screenshots` on macOS to regenerate `assets/screenshots/popover.svg`.

### Releases

Configure Git to sign commits with a key GitHub recognizes. You need permission to push to `main`
and create `v*` tags.

Install `cargo-edit` for `cargo set-version` and a compatible version of
[Node.js](https://github.com/release-it/release-it/blob/main/package.json). Run the release command
from a clean `main` checkout tracking `origin/main`.

```bash
make release-patch
```

Use `make release-minor` or `make release-major` for a larger bump. CI publishes the release ZIP
with generated release notes and opens a cask update PR in
[`hu553in/homebrew-tap`](https://github.com/hu553in/homebrew-tap). This needs the
`HOMEBREW_TAP_TOKEN` Actions secret with **Contents** and **Pull requests** read/write access on
that repo.

## License

[MIT](LICENSE). Packaged apps include `LICENSE` and `THIRD_PARTY_LICENSES.txt` in
`Contents/Resources`.
