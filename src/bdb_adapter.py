"""Small single-threaded DAP adapter for Python when debugpy cannot start."""
import bdb
import json
import os
import reprlib
import sys
import traceback

# Reserve the protocol pipes, including when a script writes directly to fd 1.
reader = os.fdopen(os.dup(0), "rb")
writer = os.fdopen(os.dup(1), "wb")
os.dup2(2, 1)
with open(os.devnull, "rb") as null:
    os.dup2(null.fileno(), 0)
seq = 0


def send(**msg):
    global seq
    seq += 1
    data = json.dumps(dict(msg, seq=seq)).encode()
    writer.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
    writer.flush()


def event(name, **body):
    send(type="event", event=name, body=body)


def read():
    line = reader.readline()
    if not line:
        raise bdb.BdbQuit
    size = int(line.split(b":", 1)[1])
    reader.readline()
    return json.loads(reader.read(size))


class Adapter(bdb.Bdb):
    def user_line(self, frame):
        if self.first:
            self.first = False
            if not self.break_here(frame):
                self.set_continue()
                return
        event("stopped", reason="breakpoint" if self.get_break(frame.f_code.co_filename, frame.f_lineno) else "step", threadId=1)
        self.commands(frame)

    def commands(self, frame=None):
        while True:
            request = read()
            cmd = request["command"]
            args = request["arguments"]
            reply = dict(type="response", command=cmd, request_seq=request["seq"])
            body = {}
            if cmd == "launch":
                self.path = args["program"]
                event("initialized")
            elif cmd == "initialize":
                body["supportsConfigurationDoneRequest"] = True
            elif cmd == "setBreakpoints":
                src = args["source"]["path"]
                self.clear_all_file_breaks(src)
                body["breakpoints"] = []
                for bp in args["breakpoints"]:
                    err = self.set_break(src, bp["line"])
                    body["breakpoints"].append(dict(verified=not err, message=err or ""))
            elif cmd == "stackTrace":
                frames = []
                current = frame
                while current and current is not self.botframe:
                    path = current.f_code.co_filename
                    frames.append(dict(id=len(frames)+1, name=current.f_code.co_name,
                                       line=current.f_lineno, column=1,
                                       source=dict(path=path, name=os.path.basename(path))))
                    current = current.f_back
                body["stackFrames"] = frames
            elif cmd == "scopes":
                body["scopes"] = [dict(name="Locals", variablesReference=1, expensive=False)]
            elif cmd == "variables":
                body["variables"] = [dict(name=k, value=reprlib.repr(v), variablesReference=0)
                                     for k, v in list(frame.f_locals.items()) if not k.startswith("__")][:100]
            elif cmd == "next":
                self.set_next(frame)
            elif cmd == "stepIn":
                self.set_step()
            elif cmd == "stepOut":
                self.set_return(frame)
            elif cmd == "continue":
                self.set_continue()
            elif cmd not in ("disconnect", "configurationDone"):
                send(**reply, success=False, message="Unsupported command")
                continue
            send(**reply, success=True, body=body)
            if cmd == "disconnect":
                raise bdb.BdbQuit
            if cmd in ("configurationDone", "next", "stepIn", "stepOut", "continue"):
                return

    def start(self):
        self.commands()
        self.first = True
        sys.argv = [self.path]
        sys.path[0] = os.path.dirname(self.path)
        with open(self.path, "rb") as file:
            code = compile(file.read(), self.path, "exec")
        self.run(code, {"__name__": "__main__", "__file__": self.path, "__package__": None})


try:
    Adapter().start()
except bdb.BdbQuit:
    pass
except Exception:
    traceback.print_exc()
    sys.exit(1)

