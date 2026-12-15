from pathlib import Path
from hashlib import sha256
root = Path(__file__).resolve().parents[2]
expected = {
  "abl/src-tauri/assets/project-board.json": "708c66440d49a3e9824e3353ed885b4a9c3dbc191c8d886e2d7cd251336dd8c6",
  "board/board.json": "708c66440d49a3e9824e3353ed885b4a9c3dbc191c8d886e2d7cd251336dd8c6",
  "contracts/README.md": "2916ccc65517ba8e3181b45cd6613dc577f96416c2058801bf2cf591927824c0",
  "contracts/board-recovery/1/SPEC.md": "25c45a4ae662eb59588bc64fc58fd398a9f3feb4ed7a8072e233b17c1c8eaae2",
  "contracts/board-recovery/1/schema/head.schema.json": "48e1193f1e70bebaf6d5f693c664e4aed084cac673bf6354e9a66b494e04e1d2",
  "contracts/board-recovery/1/vectors/pages.json": "abe1888cd053e067ad0279e93223b6177e08d807337a2eb73b1d1c4c5e7d721f",
  "contracts/compatibility.json": "52633759d8939d653bd09702cc8c6aa20af319bd93aa2ab293c6dace84f5ca8b",
  "docs/ecosystem/v3/cross-network-recovery.md": "e961afb6b7bbf50bc9675eea114c1f64694da6d43feb8815d4f9120d05050672",
  "mobile/android/app/build.gradle": "b4a0268fc830345a0dee4db7610ff51f24e1d4c82952a395715739ea1685538a",
  "mobile/app.json": "897fb8bed779553224ffda06d83f20dcd8013eb9e8bfdfa1794d1c3e411e568b",
  "mobile/assets/project-board.json": "708c66440d49a3e9824e3353ed885b4a9c3dbc191c8d886e2d7cd251336dd8c6",
  "mobile/package-lock.json": "b8f36bcb5b316b2204624523aa4ffc9ed84531acae76a9f4fd11bab552a6f175",
  "mobile/package.json": "8becd5af9029de00554f4e527638762c2ee3d05281838bea36194a3f2b56a923",
  "mobile/scripts/check-core-crud-contract.mjs": "e94a4537c62a321a6e0e3b0057664e21b1fb1bb1feb5d84f7a8c640db1f02053",
  "mobile/src/features/boards/BoardScreen.tsx": "9da6cc44c7a0f32af0280c86ca646210198a8c42f025d8eb4ed9a236838c547e",
  "mobile/src/features/localFirst/useLocalBoard.ts": "f1c234a704fbf64e96440b06cba2b5796d5c577814a0e4ec0764c39b317cf764",
  "mobile/src/features/roaming/journal.ts": "f37cefa6766bdd21d06474ad3aa2c290d027a3b7c62bda4d4324c6c3e6acb652",
  "mobile/src/features/roaming/nostrRelay.ts": "70b0e99517f43f838a3f2e73a99bfd2869dddb0d2aabd9bd0bba8cda863ee8ce",
  "mobile/src/features/roaming/primeBoards.ts": "1668eb375379269d3ceb52222e13b990038991d2ed5f57adfa97ea3de830dc97",
  "mobile/src/features/roaming/recovery.lab.test.ts": "9f787231098d8ee10429fe3b49957add6ee53d797c2557e58629efd9c1ef7476",
  "mobile/src/features/roaming/recovery.ts": "1b6dffd630bf213e621133a5474375a6c4a155f2c50138be6183eef5e89516a3",
  "tools/ecosystem/check_contracts.py": "c89fbf79be56c7e270e24c14b67f0c61c73172a0b2a9b0189bc78d8b20ea3713",
  "tools/ecosystem/contract_vectors.py": "7f3521bf48f39ffa6423f06845fa56c70258cfa15c521f1f87bc7808896aeb00",
  "tools/ecosystem/recovery-lab/relay.cjs": "384541487f65a5e03fb214c4fa3f9567c3d88e3a64a960aea2756be62941756e",
  "tools/ecosystem/recovery-lab/run.sh": "efe639865d5be9a956122773199d7a2c731d14ab256f82df67851a09f4cb6acb",
  "web/backend/assets/project-board.json": "708c66440d49a3e9824e3353ed885b4a9c3dbc191c8d886e2d7cd251336dd8c6",
  "web/backend/crates/nostr-transport/src/lib.rs": "42f494c32edbba8db4ee78324ac7fef9c7e02bf5e816e6f721ce40a6309c3631",
  "web/backend/src/transports/recovery.rs": "38c3320abec75526290e649168befff536da5a7cc3e10e3428efa401a5724ae6",
  "web/backend/src/transports/recovery_test.rs": "7f39a69468588a4250eb07d70ca0a784649c8027fdfa52d1742074429b786513",
  "web/backend/src/transports/roaming.rs": "50420989da38fd9e2271697ea9def96bb44a1b9c1f0d219da10d23ba1ad58d3c"
}
for name, digest in expected.items():
    if sha256((root/name).read_bytes()).hexdigest() != digest:
        raise SystemExit("Unexpected candidate bytes: " + name)
print("r86: verified",len(expected),"candidate inputs (runtime logs in patch reports)")
