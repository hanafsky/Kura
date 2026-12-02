# Releasing kura

1. Set `version` in `Cargo.toml` (and `Cargo.lock`, `cargo check`) and `[extra] version` in `site/config.toml`; commit to `main`.
2. Tag and push: `git tag v1.6.0 && git push origin v1.6.0`.
3. `.github/workflows/release.yml` then:
   - builds the four targets (`aarch64` / `x86_64` × `apple-darwin` / `unknown-linux-musl`), each as `kura-<target>.tar.gz` (holding `kura-<target>/kura`) with `kura-<target>.tar.gz.sha256`;
   - checks that both Linux binaries are statically linked (`file` says `statically linked` or `static-pie linked`), so they run on any distribution whatever its glibc;
   - publishes the GitHub release;
   - updates the Homebrew tap (below).

The release file names are relied on by `install.sh`, `[package.metadata.binstall]` in `Cargo.toml`, `.github/scripts/homebrew-formula.sh` and the docs: keep them.

## The Homebrew tap

[hanafsky/homebrew-tap](https://github.com/hanafsky/homebrew-tap) holds `Formula/kura.rb`. After each tagged release, the `homebrew` job of `release.yml` writes it with `.github/scripts/homebrew-formula.sh <tag> <dir with the .sha256 files>` and pushes it to the tap's `main` (no commit when nothing changed).

The job needs the repository secret **`HOMEBREW_TAP_TOKEN`**. Without it, the job prints a notice and succeeds; the tap stays at the old version. To create it:

1. GitHub → Settings → Developer settings → Personal access tokens → **Fine-grained tokens** → Generate new token.
2. Resource owner: `hanafsky`. Repository access: **Only select repositories** → `hanafsky/homebrew-tap` (nothing else).
3. Repository permissions: **Contents: Read and write** (Metadata: Read-only is added by itself). No other permission.
4. Pick an expiration and generate; copy the token.
5. In hanafsky/Kura → Settings → Secrets and variables → Actions → New repository secret: name `HOMEBREW_TAP_TOKEN`, value the token.

When the token expires, the job fails at checking out the tap: make a new one the same way and replace the secret.

To write the formula by hand (for example for a release made before the secret existed):

```sh
gh release download v1.6.0 -R hanafsky/Kura -p '*.sha256' -D /tmp/kura-sums
.github/scripts/homebrew-formula.sh v1.6.0 /tmp/kura-sums > ../homebrew-tap/Formula/kura.rb
brew style ../homebrew-tap/Formula/kura.rb
```

## The install script

`install.sh` at the root of the repository is served by the site at <https://hanafsky.com/Kura/install.sh> (`.github/workflows/pages.yml` copies it into `site/static/` before building; a change of `install.sh` on `main` deploys the site). It downloads `releases/latest/download/…`, so a new release needs no change to it. `cargo test --test install_sh` runs it against stub `uname` / `curl` / `wget`, without the network.

---

## リリースの手順（日本語の要約）

1. `Cargo.toml`（と `Cargo.lock`）と `site/config.toml` の `version` を上げて `main` にコミット。
2. `git tag v1.6.0 && git push origin v1.6.0`。
3. `release.yml` が 4 種をビルドし、Linux 版が静的リンクか `file` で確かめ、リリースを作り、Homebrew の tap の `Formula/kura.rb` を新しい版と sha256 で書き換えて push する。

tap の更新には Secret **`HOMEBREW_TAP_TOKEN`** が要る（無ければその手順を飛ばし、失敗にはしない）。作り方：GitHub の Settings → Developer settings → Personal access tokens → **Fine-grained tokens** で、Repository access を **`hanafsky/homebrew-tap` だけ**、Repository permissions を **Contents: Read and write だけ**にして作り、hanafsky/Kura の Settings → Secrets and variables → Actions に `HOMEBREW_TAP_TOKEN` として登録する。期限が切れたら同じ手順で作り直す。
