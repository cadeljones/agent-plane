import os
import socket
import sys
import threading

with socket.create_connection(("127.0.0.1", int(sys.argv[1])), timeout=5) as target:
    target.settimeout(None)

    def upload():
        try:
            while chunk := os.read(0, 16384):
                target.sendall(chunk)
            target.shutdown(socket.SHUT_WR)
        except OSError:
            return

    threading.Thread(target=upload, daemon=True).start()
    while chunk := target.recv(16384):
        view = memoryview(chunk)
        while view:
            view = view[os.write(1, view):]
