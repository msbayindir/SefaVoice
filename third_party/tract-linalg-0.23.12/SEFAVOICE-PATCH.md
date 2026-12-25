# SefaVoice patch of tract-linalg 0.23.12 (T025-Y1)

This folder is a copy of the crates.io package with **one function body changed**. It replaces
the original through `[patch.crates-io]` in the root `Cargo.toml`.

- **Origin:** crate `tract-linalg`, version 0.23.12, from crates.io (upstream:
  <https://github.com/sonos/tract>, folder `linalg`, commit
  `179de706cc7fc28d35af6ca4a98ad51295f1c722` according to `.cargo_vcs_info.json`).
- **Checksum of the original `.crate` file (SHA-256, the one crates.io lists):**
  `4a005c6646c170ecee8dd1669f8e4ebddffd0d4f13dc9f0a7109a8a89b331bc8`
- **Licence:** MIT OR Apache-2.0, unchanged (`LICENSE`, `LICENSE-MIT`, `LICENSE-APACHE`).
- **Added files:** this one only.

## Why

On Windows, `cache::detect()` starts the external program `wmic` (by bare name, found through
the search path) to read the L2/L3 cache sizes, the first time a model is loaded. SefaVoice
starts no external programs: a console window may flash and take the focus from a game,
security software may object, and a bare name can be resolved to a different program.

Upstream has no switch for it: `cache_info()` calls `detect()` unconditionally and keeps the
result in a private static; `TRACT_LLC_BYTES` and the other settings are read elsewhere and do
not prevent the call. 0.23.12 was the newest release when this was written.

## Effect

The function is compiled for Windows only; nothing changes elsewhere. On x86-64,
`cache_info()` fills every unknown level from CPUID (upstream code, used for machines without
`wmic`). The sizes only steer how matrix work is split into blocks.

## The change

```diff
--- a/src/cache.rs
+++ b/src/cache.rs
@@ -472,28 +472,9 @@
 
 #[cfg(target_os = "windows")]
 fn detect() -> CacheInfo {
-    // wmic only reports L2/L3 (in KiB) and is deprecated on Win11; it is the
-    // dependency-free option. L1 is left unknown (→ l1_data_or_default).
-    // A future GetLogicalProcessorInformationEx probe would also yield L1.
-    let mut ci = CacheInfo::default();
-    if let Ok(out) = std::process::Command::new("wmic")
-        .args(["cpu", "get", "L2CacheSize,L3CacheSize", "/format:value"])
-        .output()
-    {
-        for line in String::from_utf8_lossy(&out.stdout).lines() {
-            let line = line.trim();
-            if let Some(v) = line.strip_prefix("L2CacheSize=") {
-                if let Ok(kb) = v.trim().parse::<usize>() {
-                    ci.l2 = kb * 1024;
-                }
-            } else if let Some(v) = line.strip_prefix("L3CacheSize=") {
-                if let Ok(kb) = v.trim().parse::<usize>() {
-                    ci.l3 = kb * 1024;
-                }
-            }
-        }
-    }
-    ci
+    // SefaVoice patch: upstream runs an external program here to read the L2/L3 sizes.
+    // Unknown sizes are filled from CPUID by `cache_info` on x86-64.
+    CacheInfo::default()
 }
 
 #[cfg(not(any(
```

## Checking and removing it

Unpack the original package (`tract-linalg-0.23.12.crate`, checksum above) and compare:
`diff -r <original> third_party/tract-linalg-0.23.12` must show only this file and the change
above. CI fails if the packaged `SefaVoice.exe` contains the text `wmic`.

`cargo audit` and `cargo deny` match advisories against crates.io packages; this copy has no
registry source, so **advisories for `tract-linalg` must be checked by hand**. Remove the copy
and the `[patch.crates-io]` entry as soon as an upstream release starts no program here.
