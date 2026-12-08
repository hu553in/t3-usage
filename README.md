# T3Usage

T3Usage is a macOS menu bar app that shows live usage limits from your local
[T3 Code](https://t3.codes) server. Click the menu bar icon to open the limits popover, where you
can refresh limits or quit the app.

<p align="center">
  <a href="assets/screenshots/popover.svg"><img src="assets/screenshots/popover.svg" alt="T3Usage macOS menu bar popover showing sample usage limits for Codex, Antigravity, and Claude" width="579"></a>
</p>

## Install

On macOS 13 or later, install the Xcode Command Line Tools and
[stable Rust](https://www.rust-lang.org/tools/install). Then download and build T3Usage:

```sh
git clone https://github.com/hu553in/t3-usage.git
cd t3-usage
make build
```

Move `T3Usage.app` to **Applications** and open it while T3 Code is running. On first launch,
T3Usage mints a read-only (`orchestration:read`) local session token using `~/.t3/bin/t3` and caches
it in `~/Library/Application Support/T3Usage/session.json`.

T3Usage is ad hoc signed and not notarized. If macOS blocks it after you move it to
**Applications**, run this command in Terminal and open it again.

```sh
xattr -cr /Applications/T3Usage.app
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
brew install cargo-audit shfmt
bunx lefthook install
make check
```

`make check-fix` applies automatic fixes.
