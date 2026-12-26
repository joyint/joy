# Copyright (c) 2026 Joydev GmbH (joydev.com)
# SPDX-License-Identifier: MIT
"""A GitHub that holds one release of joy, for installer.sh.

usage: release_server.py <directory of the assets> <port file> <version file>

Every file in the directory is an asset of the latest release; its version
is read from the version file on each request, so a test can publish the
next one. Serves what the installer script and `joy update` ask GitHub for.
"""
import json
import pathlib
import sys
from http.server import BaseHTTPRequestHandler
from socketserver import ThreadingTCPServer

assets, port_file, version_file = (pathlib.Path(arg) for arg in sys.argv[1:4])


class GitHub(BaseHTTPRequestHandler):
    def do_GET(self):
        base = f"http://127.0.0.1:{self.server.server_address[1]}"
        tag = "v" + version_file.read_text().strip()
        release = {
            "tag_name": tag,
            "name": tag,
            "url": f"{base}/release",
            "prerelease": False,
            "assets": [
                {
                    "name": f.name,
                    "url": f"{base}/{f.name}",
                    "browser_download_url": f"{base}/{f.name}",
                }
                for f in sorted(assets.iterdir())
            ],
        }
        file = assets / self.path.rsplit("/", 1)[-1]
        if self.path == "/api/v3/repos/joyint/joy/releases/latest":
            body = json.dumps(release).encode()
        elif self.path == "/api/v3/repos/joyint/joy/releases":
            body = json.dumps([release]).encode()
        elif file.is_file():
            body = file.read_bytes()
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


# not ThreadingHTTPServer: it asks the resolver for its own name before it
# serves, which takes seconds on macOS
server = ThreadingTCPServer(("127.0.0.1", 0), GitHub)
port_file.write_text(str(server.server_address[1]))
server.serve_forever()
