# Releasing, Code Signing & Microsoft Store (MSIX)

GitHub Actions automates building, optional `.exe` signing, MSIX packaging, checksum generation, and publishing releases in [.github/workflows/release.yml](../.github/workflows/release.yml).

## 1. Microsoft Store (MSIX — Free, No Certificate Purchase Needed)

Microsoft Store individual developer registration is free (`storedeveloper.microsoft.com`, requires Microsoft account + photo ID verification), and Microsoft signs your `.msix` automatically during Store certification.

### Local MSIX Build

```powershell
.\scripts\package-msix.ps1 `
  -IdentityName "YOUR-PARTNER-CENTER-NAME" `
  -Publisher "CN=YOUR-PARTNER-CENTER-PUBLISHER" `
  -PublisherDisplayName "Your Name" `
  -Version "0.1.0.0"
```

This creates `dist\pulse-monitor.msix` using [packaging/msix/AppxManifest.xml](../packaging/msix/AppxManifest.xml) and [packaging/msix/Assets/](../packaging/msix/Assets/).

### Automated MSIX in GitHub Releases

Set these optional **Repository Variables** (`Settings → Secrets and variables → Actions → Variables`) once your app is reserved in Partner Center:
- `MSIX_IDENTITY_NAME`
- `MSIX_PUBLISHER`
- `MSIX_PUBLISHER_DISPLAY`

Then upload the generated `pulse-monitor.msix` from the GitHub Release (or workflow artifacts) to Partner Center. When running as an MSIX package, Pulse Monitor automatically skips self-copying in `install.rs` and uses `Windows.ApplicationModel.StartupTask` (`PulseMonitorStartup`) in `autostart.rs`.

---

## 2. Direct `.exe` Code Signing (Optional, for Standalone GitHub Downloads)

### Option A: Free Open-Source Signing (SignPath Foundation)

Apply at [SignPath Foundation](https://about.signpath.io/product/open-source) for `chavananand/pulse-monitor`, then configure:
- **Secret:** `SIGNPATH_API_TOKEN`
- **Variables:** `SIGNPATH_ORG_ID`, `SIGNPATH_PROJECT_SLUG`, `SIGNPATH_POLICY_SLUG`

### Option B: Azure Artifact Signing

- **Secrets:** `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID`
- **Variables:** `AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_CERT_PROFILE`

## Publishing a GitHub Release

```powershell
git tag v0.1.1
git push origin v0.1.1
```
