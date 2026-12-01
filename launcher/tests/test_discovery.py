"""L-R1: regression probes use fake OS command outputs, never a real deployment."""
from __future__ import annotations

import json
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from launcher_app import discovery as d, local, paths, probes, remote, runner, state, view

ROOT = Path(__file__).resolve().parents[2]
HOST = probes.detect_platform("Linux", {"ID": "manjaro", "ID_LIKE": "arch"})
TAG = "1.0.0-beta.10-44219a312345"


def docker_run(*, mode="running", config="/deleted/UserTestSpace/old/web/deploy/bootstrap/compose.yaml",
               port=8082, tag=TAG, duplicate=False, foreign=False, volume_only=False, local_engine=True):
    services = ["gateway", "backend", "web", "postgres"]
    if duplicate:
        services.append("backend")
    if mode == "partial":
        services.pop()
    if mode == "empty" or volume_only:
        services = []
    ids = [f'{i+1:012x}' for i in range(len(services))]
    calls = []

    def run(argv, timeout):
        calls.append(argv)
        if argv[:2] == ["docker", "ps"]:
            if mode == "unavailable":
                return 1, "", "permission denied"
            return 0, '\n'.join(ids), ""
        if argv[:2] == ["docker", "inspect"]:
            lines = []
            for service in services:
                image = {"gateway": "p2pkanban/gateway:local", "postgres": "postgres:16-alpine",
                         "web": "p2pkanban/web:" + tag, "backend": "p2pkanban/backend:" + tag}[service]
                if foreign and service == "backend":
                    image = "other/backend:latest"
                mounts = {"postgres": [d.PROJECT + "_postgres_data"],
                          "backend": [d.PROJECT + "_bootstrap_secrets"]}.get(service, [])
                running = mode != "stopped"
                healthy = "healthy" if mode != "unhealthy" or service != "backend" else "unhealthy"
                binding = {"8080/tcp": [{"HostIp": "127.0.0.1", "HostPort": str(port)}]} if service == "gateway" else {}
                fields = [d.PROJECT, service, image, running, healthy if running else None,
                          binding, binding if running else {}, config, "False"]
                lines.append('\t'.join(map(json.dumps, fields)) + '\t' + ' '.join(map(json.dumps, mounts)))
            return 0, '\n'.join(lines) + '\n', ""
        if argv[:3] == ["docker", "volume", "ls"]:
            return 0, '\n'.join(d.VOLUMES) if volume_only else "unrelated_volume\n", ""
        if argv[:3] == ["docker", "context", "inspect"]:
            return 0, json.dumps("unix:///var/run/docker.sock" if local_engine else "ssh://remote"), ""
        if argv[:2] == ["pacman", "-Q"]:
            return 0, "p2pkanban 0.1.0-1\n", ""
        if argv[:2] == ["pgrep", "-x"]:
            return 1, "", ""
        raise AssertionError(argv)
    return run, calls


class DiscoveryTest(unittest.TestCase):
    def setUp(self):
        self.data = tempfile.TemporaryDirectory()
        self.addCleanup(self.data.cleanup)
        self.env = patch.dict(os.environ, {"DOCKER_HOST": "", "DOCKER_CONTEXT": "",
                                           "XDG_DATA_HOME": self.data.name, "LOCALAPPDATA": self.data.name})
        self.env.start()
        self.addCleanup(self.env.stop)

    def test_running_deleted_checkout(self):
        run, calls = docker_run()
        status = d.web(run)
        self.assertEqual(status["state"], "running")
        self.assertEqual(status["url"], "http://127.0.0.1:8082")
        self.assertEqual(status["version"], "1.0.0-beta.10")
        self.assertIsNone(status["revision"])
        self.assertIn("--all", calls[0])
        self.assertNotIn(".Config.Env", d.FORMAT)
        self.assertIsNotNone(d.web_action_block(status, ROOT))

    def test_stopped_uses_configured_binding_and_no_url(self):
        run, _ = docker_run(mode="stopped")
        status = d.web(run)
        self.assertEqual(status["state"], "stopped")
        self.assertEqual(status["values"], {"port": 8082, "listen": "local"})
        self.assertIsNone(status["url"])

    def test_unknown_not_absent(self):
        for options in ({"mode": "unavailable"}, {"mode": "partial"}, {"duplicate": True},
                        {"foreign": True}, {"volume_only": True}):
            with self.subTest(options=options):
                run, _ = docker_run(**options)
                self.assertEqual(d.web(run)["state"], "unknown")

    def test_unhealthy_installed_not_running(self):
        run, _ = docker_run(mode="unhealthy")
        status = d.web(run)
        self.assertEqual(status["state"], "installed")
        self.assertIsNone(status["url"])

    def test_successful_empty_probe_is_absent(self):
        run, _ = docker_run(mode="empty")
        status = d.web(run)
        self.assertEqual(status["state"], "absent")
        self.assertIsNone(d.web_action_block(status, ROOT))

    def test_remote_context_not_local_url_or_mutation(self):
        run, _ = docker_run(local_engine=False)
        status = d.web(run)
        self.assertEqual(status["state"], "running")
        self.assertIsNone(status["url"])
        self.assertIsNotNone(d.web_action_block(status, ROOT))

    def test_abl_package_without_receipt(self):
        run, _ = docker_run()
        status = d.abl(run)
        self.assertEqual((status["state"], status["version"], status["revision"]), ("installed", "0.1.0-1", None))

    def test_abl_negative_vs_probe_failure(self):
        for response, expected in [((1, "", "error: package 'p2pkanban' was not found\n"), "absent"),
                                   ((1, "", "error: cannot access database"), "unknown"),
                                   ((127, "", ""), "unknown"), ((0, "unrelated 1\n", ""), "unknown")]:
            with self.subTest(response=response):
                self.assertEqual(d.abl(lambda *_: response)["state"], expected)

    def test_guard_does_not_redirect_or_execute(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            web = root / "web"
            (web / ".dev-bootstrap").mkdir(parents=True)
            (web / ".dev-bootstrap/container-stack.json").write_text(json.dumps({"webPort": 8082, "imageTag": TAG, "bindAddress": "127.0.0.1"}))
            run, _ = docker_run(config=str(web / "deploy/bootstrap/compose.yaml"))
            cmd = {"component": "web", "action": "start", "cwd": str(web)}
            self.assertIsNone(runner.guard_action(cmd, False, run))
            (web / ".dev-bootstrap/container-stack.json").write_text("{}")
            self.assertIsNotNone(runner.guard_action(cmd, False, run))
            other, _ = docker_run()
            self.assertIsNotNone(runner.guard_action(cmd, False, other))
            self.assertIsNone(runner.guard_action(cmd, True, other))

    def test_sparse_standalone_and_stale_receipt_same_installation(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            with patch.dict(os.environ, {"P2PKANBAN_LAUNCHER_HOME": str(base / "home")}):
                # No valid checkout, no GitHub cache, stale receipt must not override discovery.
                local.record_install(paths.registry_file(), "web", {"state": "absent", "sourceCommit": {"sha": "f" * 40}})
                def no_network(url):
                    raise AssertionError(url)
                run, _ = docker_run()
                for root in (base / "copy1", base / "copy2", None):
                    if root:
                        root.mkdir()
                        shutil.copy(ROOT / "ecosystem.json", root)
                    with patch.object(paths, "ecosystem_root", return_value=root):
                        value = state.build_state(root, remote.GlobalState(base / "g.json", no_network), offline=True,
                                                  host=HOST, runner=lambda *_: (1, ""), host_run=run)
                    rows = {r["id"]: r for r in value["components"]}
                    self.assertEqual(rows["web"]["installed"]["id"], "running")
                    self.assertEqual(rows["abl"]["installed"]["id"], "installed")
                    self.assertIsNone(rows["web"]["entry"])
                    self.assertEqual(rows["web"]["freshness"]["id"], "unknown")
                    self.assertEqual(view.card_actions(rows["web"])["buttons"][0]["id"], "open")
                    self.assertFalse(any(b["id"] in ("install", "remove") for b in view.card_actions(rows["web"])["buttons"]))

    def test_vendored_catalog_matches_root(self):
        if not (ROOT / "ecosystem.json").is_file():
            self.skipTest("standalone copy")
        self.assertEqual((ROOT / "ecosystem.json").read_bytes(), (ROOT / "launcher/assets/ecosystem.json").read_bytes())


if __name__ == "__main__":
    unittest.main()
