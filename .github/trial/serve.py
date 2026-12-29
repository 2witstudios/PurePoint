"""serve.py <folder> <port>: the feed. http.server's own asks for this Mac's name first, which macOS puts to the person."""
import functools
import http.server
import socketserver
import sys


class Serves(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


Serves(("127.0.0.1", int(sys.argv[2])), functools.partial(http.server.SimpleHTTPRequestHandler, directory=sys.argv[1])).serve_forever()
