"""L-R1: read-only host observations, independent of source trees and receipts.

This adapter recognizes the currently published bootstrap Compose layout and Arch
package. It does not own deployment, package installation or control-plane actions.
"""
from __future__ import annotations

import json
import os
import re
import subprocess
from pathlib import Path
from typing import Callable

PROJECT = "p2pkanban-bootstrap"
SERVICES = {"gateway", "backend", "web", "postgres"}
VOLUMES = {PROJECT + "_postgres_data", PROJECT + "_bootstrap_secrets"}
# Only selected non-secret fields. Never capture Config.Env, command, full inspect or tokens.
FIELDS = ('{{json (index .Config.Labels "com.docker.compose.project")}}',
          '{{json (index .Config.Labels "com.docker.compose.service")}}',
          '{{json .Config.Image}}', '{{json .State.Running}}',
          '{{if .State.Health}}{{json .State.Health.Status}}{{else}}null{{end}}',
          '{{json .HostConfig.PortBindings}}', '{{json .NetworkSettings.Ports}}',
          '{{json (index .Config.Labels "com.docker.compose.project.config_files")}}',
          '{{json (index .Config.Labels "com.docker.compose.oneoff")}}',
          '{{range .Mounts}}{{if eq .Type "volume"}}{{json .Name}} {{end}}{{end}}')
FORMAT = '\t'.join(FIELDS)
Run = Callable[[list[str], float], tuple[int, str, str]]


def capture(argv: list[str], timeout: float = 10) -> tuple[int, str, str]:
    try:
        done = subprocess.run(argv, capture_output=True, text=True, encoding="utf-8", errors="replace",
                              timeout=timeout, env={**os.environ, "LC_ALL": "C"},
                              creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        return done.returncode, done.stdout, done.stderr
    except (OSError, subprocess.TimeoutExpired):
        return 127, "", ""


def result(kind: str, detail: str, source: str, **fields) -> dict:
    return {"protocol": "host-discovery/1", "state": kind, "reason": None,
            "version": None, "revision": None, "url": None, "values": {},
            "detail": detail, "problems": [], "source": source, **fields}


def _bindings(value: object) -> tuple[int, str] | None:
    if not isinstance(value, dict):
        return None
    rows = value.get("8080/tcp")
    if not isinstance(rows, list) or not rows or not all(isinstance(x, dict) for x in rows):
        return None
    try:
        ports = {int(x["HostPort"]) for x in rows}
        addresses = {x["HostIp"] for x in rows}
    except (KeyError, TypeError, ValueError):
        return None
    if len(ports) != 1 or not 1 <= next(iter(ports)) <= 65535:
        return None
    # IPv6 counterpart of a wildcard is expected; other explicit bindings are not guessed.
    if addresses <= {"0.0.0.0", "::", ""}:
        listen = "lan"
    elif addresses == {"127.0.0.1"}:
        listen = "local"
    else:
        return None
    return next(iter(ports)), listen


def _local_engine(run: Run) -> bool:
    endpoint = os.environ.get("DOCKER_HOST") if not os.environ.get("DOCKER_CONTEXT") else None
    if not endpoint:
        code, out, _ = run(["docker", "context", "inspect", "--format", '{{json .Endpoints.docker.Host}}'], 10)
        try:
            endpoint = json.loads(out) if code == 0 else None
        except ValueError:
            return False
    return isinstance(endpoint, str) and endpoint.startswith(("unix://", "npipe://"))


def web(run: Run = capture) -> dict:
    source = "docker"
    code, out, _ = run(["docker", "ps", "--all", "--filter", f"label=com.docker.compose.project={PROJECT}",
                        "--format", "{{.ID}}"], 10)
    if code != 0:
        return result("unknown", "Docker недоступен: наличие web не установлено", source)
    ids = out.split()
    if len(ids) > 32 or len(ids) != len(set(ids)) or any(not re.fullmatch(r"[0-9a-f]{12,64}", x) for x in ids):
        return result("unknown", "Неоднозначный список контейнеров web", source)
    containers = {}
    if ids:
        code, out, _ = run(["docker", "inspect", "--type", "container", "--format", FORMAT, *ids], 15)
        if code != 0:
            return result("unknown", "Docker inspect не подтвердил список web", source)
        try:
            lines = out.splitlines()
            if len(lines) != len(ids):
                raise ValueError()
            for line in lines:
                parts = line.split("\t")
                if len(parts) != len(FIELDS):
                    raise ValueError()
                project, service, image, running, health, configured, actual, config, oneoff = map(json.loads, parts[:-1])
                mounts = set(json.loads('[' + ','.join(parts[-1].split()) + ']'))
                if project != PROJECT or not isinstance(running, bool):
                    raise ValueError()
                if oneoff in ("True", "true") or service == "bootstrap-init":
                    continue
                if service not in SERVICES or service in containers:
                    raise ValueError()
                containers[service] = dict(image=image, running=running, health=health,
                                           configured=configured, actual=actual, config=config, mounts=mounts)
        except (ValueError, TypeError):
            return result("unknown", "Неоднозначные Compose labels или inspect web", source)
    if not containers:
        code, out, _ = run(["docker", "volume", "ls", "--format", "{{.Name}}"], 10)
        if code != 0:
            return result("unknown", "Не удалось проверить сохранённые тома web", source)
        remaining = VOLUMES.intersection(out.splitlines())
        if remaining or ids:
            return result("unknown", "Остались тома или служебные контейнеры web; требуется восстановление, не новая установка", source,
                          residualOnly=not ids and remaining == VOLUMES)
        return result("absent", "В активном Docker context нет bootstrap-контейнеров и ожидаемых томов", source,
                      localEngine=_local_engine(run))
    if set(containers) != SERVICES:
        return result("unknown", "Неполный Compose stack web; не считать новой установкой", source)
    gateway, backend, frontend, postgres = (containers[x] for x in ("gateway", "backend", "web", "postgres"))
    images = [x["image"] for x in (gateway, backend, frontend, postgres)]
    if (not all(isinstance(x, str) for x in images) or images[0] != "p2pkanban/gateway:local"
            or not images[1].startswith("p2pkanban/backend:") or not images[2].startswith("p2pkanban/web:")
            or not images[3].startswith("postgres:")
            or PROJECT + "_postgres_data" not in postgres["mounts"]
            or PROJECT + "_bootstrap_secrets" not in backend["mounts"]):
        return result("unknown", "Compose project найден, но образы или mounts не подтверждают web deployment", source)
    tag = images[1].split(":", 1)[1]
    same_tag = tag == images[2].split(":", 1)[1]
    match = re.fullmatch(r"(.+)-([0-9a-f]{7,40})", tag) if same_tag else None
    version = match[1] if match else None
    revision = match[2] if match and len(match[2]) == 40 else None
    binding = _bindings(gateway["actual"] if gateway["running"] else gateway["configured"])
    local_engine = _local_engine(run)
    configs = [x["config"] for x in containers.values()]
    config = configs[0] if isinstance(configs[0], str) and all(x == configs[0] for x in configs) else None
    # Metadata from Docker is evidence, never a path from which to execute code.
    all_running = all(x["running"] for x in containers.values())
    all_stopped = not any(x["running"] for x in containers.values())
    healthy = all(x["health"] == "healthy" for x in containers.values())
    kind = "running" if all_running and healthy and same_tag else "stopped" if all_stopped else "installed"
    detail = {"running": "Compose stack запущен, все четыре healthcheck healthy",
              "stopped": "Compose stack установлен, контейнеры остановлены",
              "installed": "Compose stack установлен; готовность не подтверждена (частичный запуск, healthcheck или разные tags)"}[kind]
    if not local_engine:
        detail += "; локальность Docker context не подтверждена"
    values = {"port": binding[0], "listen": binding[1]} if binding else {}
    url = f"http://127.0.0.1:{binding[0]}" if binding and local_engine and kind == "running" else None
    return result(kind, detail, source, version=version, revision=revision, url=url, values=values,
                  composeConfig=config, localEngine=local_engine, imageTag=tag if same_tag else None)


def abl(run: Run = capture) -> dict:
    code, out, err = run(["pacman", "-Q", "p2pkanban"], 10)
    if code != 0:
        if code == 1 and not out.strip() and err.strip() == "error: package 'p2pkanban' was not found":
            return result("absent", "Пакет p2pkanban отсутствует в базе pacman (AppImage не проверялся)", "pacman")
        return result("unknown", "База pacman недоступна или ответ неоднозначен", "pacman")
    match = re.fullmatch(r"p2pkanban\s+(\S+)", out.strip())
    if not match:
        return result("unknown", "Некорректный ответ pacman -Q p2pkanban", "pacman")
    code, _, _ = run(["pgrep", "-x", "p2pkanban"], 5)
    # pgrep by name is not proof of package-process identity. Package DB proves installation only.
    detail = "Пакет p2pkanban установлен по базе pacman"
    if code == 0:
        detail += "; найден одноимённый процесс (идентичность не проверялась)"
    return result("installed", detail, "pacman", version=match[1])


def web_action_block(status: dict, root: Path | None) -> str | None:
    """L-R1 safety fence: do not delegate mutations to an unrelated checkout."""
    if status["state"] == "absent" and status.get("localEngine"):
        return None
    if status["state"] == "absent":
        return "Локальность Docker context не подтверждена; действия с web заблокированы."
    if status["state"] == "unknown":
        return "Состояние web не подтверждено; действия с deployment заблокированы до диагностики."
    if root is not None and status.get("localEngine"):
        web_root = root / "web"
        expected = web_root / "deploy/bootstrap/compose.yaml"
        config = status.get("composeConfig")
        if config and Path(config) == expected:
            try:
                saved = json.loads((web_root / ".dev-bootstrap/container-stack.json").read_text(encoding="utf-8"))
            except (OSError, ValueError):
                saved = None
            values = status.get("values", {})
            if (isinstance(saved, dict) and values.get("port") is not None
                    and saved.get("webPort") == values["port"]
                    and saved.get("imageTag", "local") == status.get("imageTag")
                    and saved.get("bindAddress", "127.0.0.1") == ("0.0.0.0" if values.get("listen") == "lan" else "127.0.0.1")):
                return None
    return "Web установлен вне этой копии; управление переносится в L-R2/L-R4."
