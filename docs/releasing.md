# Releasing & Code Signing

GitHub Actions automates building, signing (when configured), checksum generation, and publishing releases in [.github/workflows/release.yml](../.github/workflows/release.yml).

## Option A: Free Open-Source Signing (SignPath Foundation)

Because `chavananand/pulse-monitor` is a public open-source repository, you can apply for free code signing via the [SignPath Foundation](https://about.signpath.io/product/open-source).

Once approved, configure your GitHub repository:

- **Repository Secret** (`Settings → Secrets and variables → Actions → Secrets`):
  - `SIGNPATH_API_TOKEN`
- **Repository Variables** (`Settings → Secrets and variables → Actions → Variables`):
  - `SIGNPATH_ORG_ID`
  - `SIGNPATH_PROJECT_SLUG`
  - `SIGNPATH_POLICY_SLUG`

## Option B: Azure Artifact Signing

If you use Microsoft's Azure Artifact Signing (Trusted Signing):

- **Repository Secrets**:
  - `AZURE_CLIENT_ID`
  - `AZURE_TENANT_ID`
  - `AZURE_SUBSCRIPTION_ID`
- **Repository Variables**:
  - `AZURE_SIGNING_ENDPOINT` (e.g. `https://eus.codesigning.azure.net/`)
  - `AZURE_SIGNING_ACCOUNT`
  - `AZURE_CERT_PROFILE`

## Publishing a Release

Push a version tag once ready:

```powershell
git tag v0.1.0
git push origin v0.1.0
```

The workflow builds `pulse-monitor.exe`, signs it if Option A or Option B secrets are present, verifies the signature via `signtool verify /pa /v`, generates `pulse-monitor-win64.zip` and `SHA256SUMS.txt`, and publishes the GitHub Release.
