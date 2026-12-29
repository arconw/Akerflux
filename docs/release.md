# Release from main

Use the x86-64 Fedora build machine with Cargo, rootless Podman, curl,
rpmbuild, desktop-file-validate, zip and an authenticated GitHub CLI. The script
downloads the pinned release toolchain and packaging tools into
`target/release-cache/`.

Run the full build and verification from a clean checkout of main.

```sh
af run packaging/build-release.sh --dry-run v1.1.0
```

The version comes from the tag argument. Tests run first. The script then
builds the desktop and server packages, installs and checks them in containers
and under Wine, and writes the verified files to `dist/v1.1.0.*/`.

For the real release, push main first and run
`af run packaging/build-release.sh v1.1.0`. This repeats verification, tags
the tested commit and publishes the files to GitHub. The README uses latest
release links with stable download names.
