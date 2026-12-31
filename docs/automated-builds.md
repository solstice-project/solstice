# Automated builds

The `builds` workflow (`.github/workflows/builds.yml`) builds the programs from `main` and
publishes them as the prerelease `latest`.

## Get a build

Download the archive for your host from the `latest` release. The name of each archive does not
change between builds, so a script can use a fixed address:

```sh
curl -LO https://github.com/solstice-project/solstice/releases/download/latest/solstice-linux-x86_64.tar.gz
curl -LO https://github.com/solstice-project/solstice/releases/download/latest/SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf solstice-linux-x86_64.tar.gz
solstice-linux-x86_64/solstice --version
```

| archive | host |
|---|---|
| `solstice-linux-x86_64.tar.gz` | Linux, x86-64 |
| `solstice-linux-aarch64.tar.gz` | Linux, AArch64 |
| `solstice-linux-ppc64le.tar.gz` | Linux, ppc64le |
| `solstice-macos-aarch64.tar.gz` | macOS, Apple silicon |
| `solstice-macos-x86_64.tar.gz` | macOS, Intel |
| `solstice-windows-x86_64.zip` | Windows, x86-64 |

Each archive holds `solstice`, `solstice-as400-panel`, `LICENSE`, `NOTICE` and the licences of the
crates from outside this repository.

* The Linux programs need glibc 2.39 or later (Ubuntu 24.04, for example). On an older system,
  build from source.
* The programs are not signed. macOS blocks a program that a browser downloaded. To permit it, run
  `xattr -d com.apple.quarantine` on each program.
* The windows of the programs need GTK 4, which the archives do not include.
* AIX and IBM i have no automated build. Build from source on those hosts.

## When a build runs

| event | builds | publishes |
|---|---|---|
| A push to `main` that changes the crates, the licence files or the build itself | yes | yes |
| A pull request that changes the build itself | yes | no |
| A manual run on `main` | yes | yes |
| A manual run on a different branch | yes | no |

A push that changes only other files, such as the documents, does not start a build. The tag
`latest` thus names the commit of the newest published build, which can be older than the newest
commit on `main`.

## How a build is published

1. Each host builds the programs in the `release` profile and starts `solstice --version`. The
   Apple silicon programs are a cross build on an Intel Mac, which cannot start them. The workflow
   examines their architecture and signature instead.
2. `scripts/package-build.sh` makes the archive.
3. When all hosts are successful, the `publish` job moves the tag `latest` to the commit, and then
   replaces the archives, `SHA256SUMS` and the notes of the release.

If one host fails, the workflow publishes nothing and the previous build stays available. One run
on `main` finishes before the next run starts. The workflow does not run the tests: the `ci`
workflow does that for the same push, and its result does not stop a publish.

The tag `latest` moves. To update a local copy of it, run `git fetch --force origin tag latest`.
