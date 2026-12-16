# winapi 0.2.8 — TaroMesh ARM64 patch

Upstream: crates.io `winapi 0.2.8` (MIT, see LICENSE.md).

`vendor/scrap` (DXGI screen capture) is the only consumer. The 0.2.8 release
predates Windows on ARM64 and gates every 64-bit pointer-sized type/structure
only on `target_arch = "x86_64"`, so `aarch64-pc-windows-msvc` fails with
missing `ULONG_PTR` / `WSACOMPLETION` / `INPUT` definitions.

Patch: extend those 64-bit gates to `any(target_arch = "x86_64", target_arch = "aarch64")`.
The x86 and x86_64 branches are unchanged. `#![allow(warnings)]` silences the old
crate's lints since it is a vendored dependency.

Remove this patch and use upstream `winapi 0.3+` only after replacing scrap's
DXGI bindings; do not bump 0.2.8 in place (no such ARM64 release exists).
