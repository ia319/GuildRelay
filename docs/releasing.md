# Release GuildRelay

Use this guide to publish six native ZIPs and their SHA-256 files from a stable Git tag. See [building](building.md) for local packages and [installation](installation.md) for download and upgrade instructions.

## Workflows

| Workflow | Trigger | Result |
|---|---|---|
| [CI](../.github/workflows/ci.yml) | Pull request, push to `main` or manual dispatch | Runs the native matrix with read-only access. For a `main` push with a matching stable tag on the same commit, CI leaves the matrix to Release. Manual runs and untagged pushes retain build artifacts for seven days. |
| [Native packages](../.github/workflows/build.yml) | Reusable workflow called by CI and Release | Builds, tests and packages Windows, Linux and macOS on both `x86_64` and `aarch64`. |
| [Release](../.github/workflows/release.yml) | Creation of a `v*` tag | Checks the tag and commit, builds all targets, prepares signed or unsigned assets, verifies the full set and publishes a GitHub release. |

The [packager](../scripts/package.py) uses `package.version` in [Cargo.toml](../Cargo.toml) for the CLI, MCP server, plugin and filenames. [Archive verification](../scripts/artifacts.py) reads the machine type from the executable and rejects mismatches, extra entries, wrong plugin versions and invalid digests.

## Configure release access

1. Protect `main` and restrict creation, changes and deletion of release tags to trusted maintainers. Review workflow changes before merging. Pin external actions to full commit hashes.
2. Configure the GitHub environments `release-windows`, `release-macos`, `release-linux` and `release`. Limit deployment to trusted release tags and set any required reviewers. Store signing secrets only in the matching platform environment.
3. Select signing for each platform with the repository variables below. Use lowercase `true` or `false`. An unset variable defaults to `false`. The release notes record each setting.

Only the publishing job has `contents: write`. It downloads verified assets without checking out repository code. For public repositories the verification job creates [build attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations) for the final files. GitHub attestations identify the workflow that produced the release. Operating systems use publisher certificates to verify signed executables.

### Windows

Set `SIGN_WINDOWS=true` to sign both Windows executables with the Windows SDK [SignTool](https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool). Provide these secrets in `release-windows`.

| Secret | Value |
|---|---|
| `WINDOWS_PFX_BASE64` | Single-line Base64 of a password-protected PFX containing a trusted code-signing identity and its private key. |
| `WINDOWS_PFX_PASSWORD` | PFX password. |

The signing job applies a SHA-256 Authenticode signature and an RFC 3161 timestamp, then verifies the signature. This integration requires an exportable credential. For a hardware-backed or cloud-only key, integrate the publisher's signing service before enabling the job.

### macOS

Set `SIGN_MACOS=true` to sign both Mac executables with a Developer ID Application certificate and submit the resulting ZIPs for [Apple notarization](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution). Provide these secrets in `release-macos`.

| Secret | Value |
|---|---|
| `MACOS_SIGNING_IDENTITY` | Full certificate name beginning with `Developer ID Application:` followed by the developer name and team ID. |
| `MACOS_P12_BASE64` | Single-line Base64 of the password-protected PKCS#12 signing identity. |
| `MACOS_P12_PASSWORD` | Identity password. |
| `APPLE_API_KEY_BASE64` | Single-line Base64 of the App Store Connect team API key file (`.p8`). |
| `APPLE_KEY_ID` and `APPLE_ISSUER_ID` | Key ID and team issuer ID for notarization. |

The [signing helper](../scripts/signing.py) uses temporary files and a temporary keychain on the hosted runner. It verifies the hardened runtime signature and waits for Apple's `Accepted` status. Keep private keys, passwords and encoded secrets out of source control and logs. Enabling either signing option makes signing mandatory for that platform. Missing credentials or a failed check stops publication.

## Publish a stable version

1. Set `package.version` to the intended `MAJOR.MINOR.PATCH` value. Refresh the local package entry in `Cargo.lock` and review the diff. Update the [changelog](../CHANGELOG.md) with user-visible changes and any upgrade instructions. Check [third-party notices](building.md#third-party-notices) and confirm the intended signing settings.
2. Run the [repository checks](building.md#check-changes) and [build and verify the package](building.md#build-the-local-package). From the repository root, run `python -B scripts/release.py --tag v0.1.0 check-tag` with the intended tag. This checks the version locally without publishing.
3. Merge the reviewed changes into `main` locally. Confirm that the working tree is clean and the release commit includes the version, lockfile and changelog.
4. Create a new stable tag on that commit and push the branch and tag together. For example, run `git tag v0.1.0` followed by `git push --atomic origin main refs/tags/v0.1.0`. Replace `v0.1.0` with the intended tag in both commands. The release workflow checks the version and `main` history before running the six native builds. Pushing the branch separately can start a second build.
5. Review the workflow results and confirm that the release contains six ZIPs and six matching checksum files. Check the signing information and [verify the downloaded packages](installation.md#install-guildrelay).

Signing takes place after native builds. The release job regenerates checksums from the final ZIP bytes. A failure on any target prevents the publishing job from starting. If upload fails, inspect the [release draft](https://cli.github.com/manual/gh_release_create) and uploaded files before retrying. Never replace a published binary under an existing version. Issue a new version for corrected packages.
