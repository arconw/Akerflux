# Release from main

`packaging/build-release.sh` builds and verifies releases locally without GitHub Actions.

Use the x86-64 Fedora build machine with Cargo, rootless Podman, curl,
rpmbuild, rpm2cpio, desktop-file-validate, zip, Python 3 and an authenticated
GitHub CLI. The script downloads the pinned release toolchain and packaging
tools into `target/release-cache/`.

Run the full build and verification from a clean checkout of main.

```sh
af run packaging/build-release.sh --dry-run v1.1.0
```

The version comes from the tag argument. Tests run first. The script then
builds the desktop and server packages, installs and checks them in containers
and under Wine, and scans their contents and metadata for the build account's
home path and user name. The verified files go to `dist/v1.1.0.*/`.

For the real release, push main first and run
`af run packaging/build-release.sh v1.1.0`. After preflight, the script reports
the verification result on the tested commit as the `release/local-verification`
status. The GitHub CLI credentials need permission to write commit statuses.
Dry runs skip status reporting. A real release tags and publishes the tested
commit after GitHub accepts the successful verification status.

Once the first stable release is published, the script commits and pushes the
README download switch to `main`. Those links follow the latest stable release.
