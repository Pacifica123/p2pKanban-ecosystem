# P1 — delivery/progress/observability candidate (2026-12-15)

Mobile 2.1.1 / APK 33. Base d06502a/r82. Board r84 in integrated batch; final r85. 19 controlled transport/journal/trace cases PASS; TypeScript syntax and Gradle version contract PASS, original baseline FAIL for repeating 500, incomplete response, stale persisted cursor. Full TypeScript/Jest, device and WAN acceptance are not claimed. No reducer/authority/protocol changes.

Read `docs/architecture/p1-relay-delivery-progress.md` and `docs/architecture/pull-trace-v2.md`. Devctl patch P1.zip includes code, tests, board, vendor and checks; APK is built only via expo.dev web EAS preview after patch acceptance. Previous mobile PATCH_SUMMARY details were historical, not validation of P1.

Coordinator: preserve distinct wire variants before signature verification; capability-scoped singleflight, full Board projection after Activity, pending is outbox not dependency wait, cleanup trace listener on cancellation. Full npm gates required.
