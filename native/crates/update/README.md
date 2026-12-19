# `commandeer-update`

Native signed-update core extracted from the live Tauri updater for the Windows
x64 GPUI application. It is a standalone Cargo workspace crate while the parent
workspace keeps its integration list unchanged.

## Boundaries

- **Manifest** (`manifest.rs`): parses the full nine-key Tauri `latest.json`,
  keeps strict SemVer ordering, and selects `windows-x86_64-nsis` then
  `windows-x86_64`. Selected download URLs must be HTTPS.
- **Signature** (`verify.rs`): embeds the published repository public key and
  verifies Tauri-encoded minisign signatures (base64 of the public-key file and
  base64 of the `.sig` file) using `minisign-verify`. Key ID, payload, trusted
  comment and global signature checks remain enforced.
- **Policy** (`policy.rs`): installed-binary-only path policy and the 30-second
  initial / six-hour repeat schedule with per-cycle `auto_update` opt-out
  (`None`/absent means enabled).
- **Staging** (`stage.rs`): temp-file-in-destination-directory + flush + sync +
  atomic replace; stale temp cleanup; re-verification/reuse of a staged
  installer on retry; removal of corrupt staged files; cleanup of applied
  installers.
- **Handoff** (`handoff.rs`): checked NSIS arguments for passive mode
  (`/P`, `/R`, `/UPDATE`, `/ARGS`), Tauri's escaping for forwarded app
  arguments, raw extra installer args, and injected `InstallerLauncher`.
- **Flow** (`flow.rs`): one pass combining the above with injected
  `UpdateSource` network access and `InstallerLauncher` execution.
- **HTTP** (`http.rs`, `http` feature): production blocking `reqwest`/rustls
  `HttpUpdateSource` enforcing HTTPS for manifests, installers and redirects,
  bounded response sizes and request timeouts. Its transport tests use local
  `TcpListener` fixtures only; production construction never permits HTTP.

The default build performs no network, registry, process or installer calls.
Tests use only synthetic manifests, local socket fixtures and the public
`minisign-verify` fixture key/signature; the production private key is never
read or used.

## Integration notes and remaining gaps

- The Windows `InstallerLauncher` (`ShellExecuteW` result > 32 checked, no
  unconditional exit, restart/exit coordination) and the installed-release-only
  update loop live in the composition root.
- The release-only build gate (`not(debug_assertions)`) and `request_restart`
  remain host responsibilities; the schedule state machine models the loop.
- The payload is signature-verified but not inspected as a PE/`.exe`; the
  release manifest's `windows-x86_64-nsis` contract is the format boundary.
- Staged installers are retained through handoff (the installer process may not
  have opened the file yet) and removed by `cleanup_applied` on a later check.
- Rollback/backup of an already-installed package and installer-side failure
  reporting are owned by NSIS/installer integration, not this core.
