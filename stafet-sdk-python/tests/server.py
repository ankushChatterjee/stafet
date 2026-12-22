"""A real server for the tests: ``stafet serve --dev`` from this checkout's
build, on a free port, with its own state folder. Needs STAFET_DATABASE_URL
(scripts/db.sh start prints one) and the binary (STAFET_BIN, or
target/debug/stafet). Tests use their own channel and agent names, so one
database serves every run."""

from __future__ import annotations

import json
import os
import shutil
import socket
import subprocess
import tempfile
import time
import urllib.request
import uuid
from pathlib import Path

from stafet import Stafet

ROOT = Path(__file__).resolve().parents[2]


def uid() -> str:
    return uuid.uuid4().hex[:7]


class TestServer:
    def __init__(self) -> None:
        self.bin = os.environ.get("STAFET_BIN") or str(ROOT / "target/debug/stafet")
        if not os.environ.get("STAFET_DATABASE_URL"):
            raise RuntimeError("set STAFET_DATABASE_URL (scripts/db.sh start prints one)")
        self.home = tempfile.mkdtemp(prefix="stafet-sdk-")
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        self.url = f"http://127.0.0.1:{port}"
        self.env = {**os.environ, "STAFET_HOME": self.home, "STAFET_BOOTSTRAP_ADMIN": "user:admin"}
        self.proc = subprocess.Popen(
            [self.bin, "serve", "--dev", "--listen", f"127.0.0.1:{port}"],
            env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            self._wait_ready()
            token = self._admin_token()
        except BaseException:
            self.stop()
            raise
        self.admin_token = token
        self.admin = Stafet(self.url, token)

    def _wait_ready(self) -> None:
        for _ in range(200):
            try:
                if urllib.request.urlopen(f"{self.url}/readyz", timeout=1).status == 200:
                    return
            except OSError:
                time.sleep(0.1)
        raise RuntimeError("the server did not start")

    def _admin_token(self) -> str:
        # The dev server signs `user:admin` in as a profile just after it
        # starts; its CLI then mints the admin's key.
        for _ in range(50):
            r = subprocess.run(
                [self.bin, "api-key", "new", "user:admin", "--name", "sdk-tests", "--ttl", "1d", "--json"],
                env={**self.env, "STAFET_URL": self.url}, capture_output=True)
            if r.returncode == 0:
                return json.loads(r.stdout)["token"]
            time.sleep(0.1)
        raise RuntimeError("could not sign in as the admin")

    def as_(self, principal: str) -> Stafet:
        k = self.admin.request("POST", "/api-keys", body={"principal": principal, "ttl": 3600, "name": "test"})
        return Stafet(self.url, k["token"])

    def agent(self, name: str, concurrent: int = 1) -> Stafet:
        """Registers an agent that takes tasks from user:admin, and signs in as it."""
        self.admin.request("PUT", f"/agents/agent:{name}", body={
            "owner": "user:admin", "card": {"description": "test"},
            "takes_from": ["user:admin"], "limits": {"concurrent": concurrent}})
        return self.as_(f"agent:{name}")

    def start_tls(self) -> tuple[str, str]:
        """A second copy on the same database, over TLS with a self-signed
        certificate. Returns its URL and the certificate to trust."""
        d = Path(self.home)
        cert, key = d / "cert.pem", d / "key.pem"
        subprocess.run(
            ["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
             "-keyout", str(key), "-out", str(cert), "-days", "2", "-subj", "/CN=localhost",
             "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1"],
            check=True, capture_output=True)  # fmt: skip
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        env = {**self.env, "STAFET_LISTEN": f"127.0.0.1:{port}", "STAFET_PUBLIC_URL": f"https://localhost:{port}",
               "STAFET_TLS_CERT_FILE": str(cert), "STAFET_TLS_KEY_FILE": str(key),
               "STAFET_BOOTSTRAP_FILE": str(d / "invite-tls")}  # fmt: skip
        self.tls_proc = subprocess.Popen([self.bin, "serve"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        import ssl

        ctx = ssl.create_default_context(cafile=str(cert))
        for _ in range(200):
            try:
                with socket.create_connection(("127.0.0.1", port), 1) as raw, ctx.wrap_socket(raw, server_hostname="localhost"):
                    return f"https://localhost:{port}", str(cert)
            except OSError:
                time.sleep(0.1)
        raise RuntimeError("the TLS server did not start")

    def stop(self) -> None:
        if getattr(self, "tls_proc", None):
            self.tls_proc.terminate()
        self.proc.terminate()
        try:
            self.proc.wait(5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        shutil.rmtree(self.home, ignore_errors=True)
