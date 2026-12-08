# T3Usage

T3Usage is a macOS menu bar app that shows live usage limits from your local
[T3 Code](https://t3.codes) server. Click the menu bar icon to open the limits popover, where you
can refresh limits, toggle **Launch at Login** in settings (off by default), or quit the app.

<p align="center">
  <a href="assets/screenshots/popover.svg"><img src="assets/screenshots/popover.svg" alt="T3Usage macOS menu bar popover showing sample usage limits for Codex, Antigravity, and Claude" width="579"></a>
</p>

## Install

Install on Apple Silicon (macOS 13 or later) with [Homebrew](https://brew.sh):

```sh
brew install --cask hu553in/tap/t3-usage
```

Or download `T3Usage-macos-arm64.zip` from a
[release](https://github.com/hu553in/t3-usage/releases), or build from source on macOS 13 or later
with the Xcode Command Line Tools, [stable Rust](https://www.rust-lang.org/tools/install), and
[cargo-about](https://github.com/EmbarkStudios/cargo-about):

```sh
git clone https://github.com/hu553in/t3-usage.git
cd t3-usage
make build
```

For manual installs, move `T3Usage.app` to **Applications**. Open it while T3 Code is running. On
first launch, T3Usage mints a read-only (`orchestration:read`) local session token using
`~/.t3/bin/t3` and caches it in `~/Library/Application Support/T3Usage/session.json`.

T3Usage is ad hoc signed and not notarized. If macOS blocks it, remove the download quarantine and
open it again:

```sh
xattr -dr com.apple.quarantine /Applications/T3Usage.app
```

## How it works

- Discovers the running local T3 Code server from `~/.t3/userdata/server-runtime.json` (or
  `$T3CODE_HOME`).
- Subscribes to `subscribeServerConfig` with `usageLimitSources: true` over WebSocket so updates
  stream directly from T3 Code without separate provider polling or credentials.
- Clicking **Refresh** triggers `server.refreshProviders` when connected, or reconnects immediately
  when disconnected.

## Development

With Bun and Homebrew installed, run the following to set up the checks and Git hooks.

```sh
rustup component add rustfmt clippy
brew install cargo-audit cargo-about shfmt
bunx lefthook install
make check
```

`make check-fix` applies automatic fixes.

### Releases

From a clean `main` checkout with `cargo-edit` (`cargo set-version`) and Node.js installed:

```sh
make release-patch
```

Use `make release-minor` or `make release-major` for a larger bump. Pushing the tag triggers CI to
publish the release ZIP and open a cask update PR in
[`hu553in/homebrew-tap`](https://github.com/hu553in/homebrew-tap) (requires the `HOMEBREW_TAP_TOKEN`
Actions secret with **Contents** and **Pull requests** read/write access on that repo).

## License

[MIT](LICENSE). Packaged apps include `LICENSE` and `THIRD_PARTY_LICENSES.txt` in
`Contents/Resources`.
