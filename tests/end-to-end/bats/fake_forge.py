#!/usr/bin/env python3
"""A fake forge REST API for the bats end-to-end tests: one small server on
the loopback interface that the forge plugins and the forge connector
reach through their settings. No test ever touches the network.

Usage: fake_forge.py <state-dir>

It writes the port it bound to into <state-dir>/port and appends one line
per request to <state-dir>/calls. Two files carry the state a test wants to
set or read:

  <state-dir>/email          the verified addresses `GET /user/emails`
                             answers, separated by commas
  <state-dir>/login          the login `GET /user` answers
  <state-dir>/release_body   the notes of the release for the tag; an
                             empty file means there is no release yet
  <state-dir>/authorization  the Authorization header of the LAST
                             request, so a test can prove which
                             credential reached the forge
"""

import json
import os
import re
import sys
import socketserver
from http.server import BaseHTTPRequestHandler

STATE = sys.argv[1] if len(sys.argv) > 1 else "."


def read(name, default=""):
    try:
        with open(os.path.join(STATE, name), "r", encoding="utf-8") as handle:
            return handle.read()
    except OSError:
        return default


def write(name, value):
    with open(os.path.join(STATE, name), "w", encoding="utf-8") as handle:
        handle.write(value)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args):
        pass

    def record(self, body):
        with open(os.path.join(STATE, "calls"), "a", encoding="utf-8") as handle:
            handle.write(f"{self.command} {self.path} {body}\n")
        write("authorization", self.headers.get("Authorization") or "")

    def reply(self, status, payload):
        raw = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(raw)

    def body(self):
        length = int(self.headers.get("Content-Length") or 0)
        return self.rfile.read(length).decode("utf-8") if length else ""

    def handle_one(self, body):
        path = self.path.split("?")[0]
        if path in ("/user/emails", "/user") and not self.headers.get("Authorization"):
            # the account endpoints need a credential, exactly as a real forge
            # does, so a test cannot pass by accident
            return self.reply(401, {"message": "Requires authentication"})
        if path == "/user/emails":
            addresses = read("email", "alice@example.com").strip().split(",")
            return self.reply(
                200,
                [
                    {
                        "email": one.strip(),
                        "verified": True,
                        "confirmed_at": "2027-01-01T00:00:00Z",
                    }
                    for one in addresses
                    if one.strip()
                ],
            )
        if path == "/user":
            login = read("login", "alice-login").strip()
            return self.reply(
                200, {"id": 777, "login": login, "username": login, "email": None}
            )
        if re.fullmatch(r"/repos/[^/]+/[^/]+|/projects/[^/]+", path):
            return self.reply(
                200,
                {
                    "id": 1,
                    "private": False,
                    "default_branch": "main",
                    "permissions": {
                        "push": True,
                        "pull": True,
                        "project_access": {"access_level": 40},
                    },
                },
            )
        if "/releases/tags/" in path:
            notes = read("release_body")
            if not notes:
                return self.reply(404, {"message": "Not Found"})
            return self.reply(
                200,
                {"id": 1, "html_url": "https://forge.example/r/releases/tag/x", "body": notes},
            )
        if path.endswith("/releases") and self.command == "POST":
            write("release_body", json.loads(body or "{}").get("body", ""))
            return self.reply(
                201, {"id": 1, "html_url": "https://forge.example/r/releases/tag/x"}
            )
        if "/releases/" in path and self.command == "PATCH":
            write("release_body", json.loads(body or "{}").get("body", ""))
            return self.reply(200, {"id": 1, "html_url": "https://forge.example/r/releases/tag/x"})
        return self.reply(404, {"message": "Not Found"})

    def do_GET(self):  # noqa: N802 - the base class names it
        self.record("")
        self.handle_one("")

    def do_POST(self):  # noqa: N802
        body = self.body()
        self.record(body)
        self.handle_one(body)

    def do_PATCH(self):  # noqa: N802
        body = self.body()
        self.record(body)
        self.handle_one(body)


def main():
    # not HTTPServer: it asks the resolver for its own name before it serves,
    # which takes seconds on macOS
    server = socketserver.TCPServer(("127.0.0.1", 0), Handler)
    write("port", str(server.server_address[1]))
    server.serve_forever()


if __name__ == "__main__":
    main()
