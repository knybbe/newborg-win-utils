# Release signing with SignPath

Releases are meant to be signed through the [SignPath Foundation](https://signpath.org) free
open-source programme ("Free code signing provided by SignPath.io, certificate by SignPath
Foundation"). The repository side is ready; the SignPath side needs the maintainer's account.
The public policy is on [the Labs site](https://knybbe.github.io/newborg-labs/microsoft/code-signing-policy/)
and in the [README](../README.md#code-signing-policy).

## What is in the repository

| File | Purpose |
|---|---|
| [`.github/workflows/release.yml`](../.github/workflows/release.yml) | Builds x64 + ARM64 and the MSIX bundle on GitHub-hosted runners (tag push `x.y.z.w` or manual run only), uploads it as an unsigned artifact, then submits it to SignPath. The signing job does nothing until the settings below exist. |
| [`.signpath/artifact-configuration.xml`](../.signpath/artifact-configuration.xml) | Artifact configuration to paste into the SignPath project: signs the `.msixbundle` with Authenticode (SHA-256). |
| [`.signpath/policies/newborg-win-utils/release-signing.yml`](../.signpath/policies/newborg-win-utils/release-signing.yml) | Pipeline policy for the `release-signing` signing policy: GitHub-hosted runners only, no re-runs. |
| [`scripts/build-msix.ps1`](../scripts/build-msix.ps1) | `-Publisher` sets the MSIX `Identity/@Publisher`; the local test-certificate path (`new-test-cert.ps1`, `-CertThumbprint`) is unchanged. |

## One-time setup after SignPath approves the project

1. In SignPath: create project **newborg-win-utils** (slug) with the artifact configuration above
   and a signing policy **release-signing** (slug) that requires manual approval; link the trusted
   build system *GitHub.com* and install the SignPath GitHub App on this repository.
2. Create a SignPath user with *submitter* permission and an API token for it.
3. In GitHub *Settings → Secrets and variables → Actions* add:
   - secret `SIGNPATH_API_TOKEN`
   - variable `SIGNPATH_ORGANIZATION_ID`
   - variable `SIGNPATH_PUBLISHER`: the **exact subject** of the SignPath Foundation certificate as
     SignPath shows it (for example `CN="SignPath Foundation", O="SignPath Foundation", ...`).
     Windows only installs an MSIX whose manifest `Publisher` equals the certificate subject.
   - optional variables `SIGNPATH_PROJECT_SLUG` / `SIGNPATH_SIGNING_POLICY_SLUG` if the slugs differ
     from the defaults above.
4. Push a version tag (or run the workflow by hand), approve the request in SignPath, and download
   `newborg-win-utils-signed` from the workflow run.

Note that changing the MSIX publisher changes the package family name: users of the self-signed
test builds must uninstall the test build before installing the SignPath-signed one.
