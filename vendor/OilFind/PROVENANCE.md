# Oil Find vendored core

- Upstream: https://github.com/oil-oil/oil-find
- Revision: 8f7b9db9e9785eb0a75746fa7f3c66fd47aae6c8
- Revision date: 2026-10-30T22:31:13+08:00
- Upstream version metadata: 1.8.2, build 22
- Copied on: 2026-11-12 (Asia/Shanghai)
- License: MIT; upstream LICENSE is preserved in this directory.
- Included, unmodified: Sources/COilFind and Sources/OilFindCore.
- Not included: OilFindApp, OilFind executable, oilfind-cli, Pro, website, tests, or resources.

Miaosou builds these as local Swift Package targets, not as a remote package dependency.
No upstream application or private module is started. The core includes its upstream
Update types as source, but merely linking a library does not start an updater;
Miaosou's application code controls which APIs run.

SOURCE-SHA256.json records every copied source file's upstream-relative path and
SHA-256. Regenerate the vendor snapshot only by deliberately updating this revision.
