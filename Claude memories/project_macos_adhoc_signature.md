---
name: project_macos_adhoc_signature
description: CONVICTED + FIXED 2026-12-07 — every Mac release was signed AD-HOC (rcodesign ignored the SEC1 key file), so TCC re-asked every permission per update; apple-sign.sh converts the key and reads the signature back
metadata:
  type: project
---

**Convicted 2026-12-07** from `codesign -dvvv` on the owner's MacBook (v162): `Signature=adhoc`, `flags=0x2(adhoc)`. The deploy log had said it every release: "(unhandled PEM tag EC PRIVATE KEY; ignoring)". keys/photon-macos-codesign.key is SEC1 PEM; rcodesign 0.29 takes only PKCS#8 and, with no key, signs ad-hoc and exits 0. An ad-hoc signature's designated requirement is the cdhash, so macOS TCC keyed microphone, camera and local network to each build.

**Fix (scripts/lib/apple-sign.sh, used by deploy.sh and sign.sh):** `openssl pkcs8 -topk8 -nocrypt` into a 0600 temp file in XDG_RUNTIME_DIR for the one call (the key file in keys/ is untouched), `rcodesign sign … --timestamp-url none` (no Apple server in a release), then `rcodesign print-signature-info` is read back: ADHOC or no `CN=FGTW Photon` fails the deploy. Verified on a scratch copy of the v162 arm64 binary.

**Why:** an exit code of 0 proved nothing; only reading the artifact back did.

**How to apply:** the first release after this re-asks every Mac permission ONE last time (hash identity → certificate identity). Watch the update AFTER it: if macOS still re-asks, the unsealed bundle is next (`codesign --verify --strict`: "code has no resources but signature indicates they must be present"; only the bare binary is signed, and the binary's identifier org.fgtw.photon differs from the bundle id org.fgtw.photon-messenger). Related: [[project_update_flow]], [[reference_keyring_signing]].
