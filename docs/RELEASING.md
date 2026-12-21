# Releasing Stharness

Stharness follows the same release routine as ronto-harness.

## Branches and pull requests

- Everyday work lands on `dev`: feature commits, fixes, tests, docs and the
  version bump for the next release.
- Every change reaches `main` through a pull request from `dev` (or a topic
  branch based on `dev`). CI runs formatting, clippy, tests and both builds on
  pushes and pull requests targeting `main` and `dev`.
- Keep pull request titles and bodies written as release notes: say what
  changed and why in plain sentences. They feed the matching release notes.
- Never commit private host names, personal paths, internal aliases, tokens or
  local infrastructure details. Both repositories are fully public.

## Version and release notes

Before tagging a release, on `dev`:

1. Bump `version` in `Cargo.toml` (`X.Y.Z`).
2. Add `docs/releases/vX.Y.Z.md` with the release notes in the same style as
   GitHub Releases: `## What's new`, grouped feature headings and concise
   bullets describing shipped behavior and measured numbers.
3. Add the matching `vX.Y.Z` section at the top of `CHANGELOG.md`.
4. Update `README.md`, `website.md` or docs when behavior changed.
5. Run `make check`, `make build`, `make build-eval` and confirm
   `./stharness version`.

Commit that work on `dev` with a message such as `Bump version to X.Y.Z` or
`Release vX.Y.Z`, open a PR from `dev` to `main`, wait for CI and merge it into
`main`.

## Tag and publish

On `main`, after the release PR is merged:

```sh
git checkout main
git pull --ff-only origin main
git tag -a vX.Y.Z -m "Release vX.Y.Z"
git push origin vX.Y.Z
```

Pushing the tag starts `.github/workflows/release.yml`, which:

1. Verifies `docs/releases/vX.Y.Z.md` exists; a release without notes fails.
2. Runs `make check` on stable Rust.
3. Builds `stharness_X.Y.Z_<os>_<arch>.tar.gz` for `darwin`/`linux` on
   `arm64`/`amd64`.
4. Writes `checksums.txt` with SHA-256 hashes of every archive.
5. Publishes or updates the GitHub Release `vX.Y.Z` titled `vX.Y.Z` using
   `docs/releases/vX.Y.Z.md` as its body.

After the workflow finishes, confirm the release page has the four archives
and `checksums.txt`, run `stharness update --check` and keep the version bump
and notes in `CHANGELOG.md` as the permanent record.
