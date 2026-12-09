#!/usr/bin/env python3
"""A desktop client, both ways, in one file and no dependencies.

    python desktop-client.py socket  --token "$TOKEN"           # the TCP way in
    python desktop-client.py request --token "$TOKEN" "hello"   # one message
    python desktop-client.py socket  --token "$TOKEN" --conversation c2

The socket mode is what a desktop app does: hold the connection, read replies
as they arrive. The request mode is what a script does: say one thing, get the
answer back in the response. Both reach the same conversation — the token
decides the session, so the same credential from both is one conversation with
two windows on it.

`--conversation c2` talks in one of the customer's other conversations with the
bot instead of the default one (docs/connecting-clients.md section 4.1). It
needs a verified token, and the conversation must have been started and still
be open (`POST /v1/conversations` starts one); the shared token has none.

Written against `ns-app serve`; nothing here is specific to Python, and the
whole protocol is three JSON objects (docs/connecting-clients.md §1).
"""

import argparse
import json
import socket
import sys
import threading
import urllib.request
from typing import Optional

DEFAULT_SOCKET = ("127.0.0.1", 7375)
DEFAULT_HTTP = "http://127.0.0.1:8787"


def hello(token: str, conversation: Optional[str]) -> dict:
    """The hello: the token, and the conversation when one is named. Left
    out, it is the customer's default conversation."""
    said = {"token": token}
    if conversation:
        said["conversation"] = conversation
    return said


def socket_mode(host: str, port: int, token: str, conversation: Optional[str]) -> None:
    """Hold a socket open: type to send, replies print as they arrive."""
    with socket.create_connection((host, port)) as sock:
        stream = sock.makefile("rw", encoding="utf-8", newline="\n")

        # The hello is the first line. `session` is ignored unless the server
        # runs the shared token, which is loopback-only development.
        stream.write(json.dumps(hello(token, conversation)) + "\n")
        stream.flush()

        def listen() -> None:
            for line in stream:
                line = line.strip()
                if not line:
                    continue
                reply = json.loads(line)
                # A refusal has an error and no text: the bot is busy (429),
                # the message was not stored (500), or the conversation is
                # not open (404, and then the server closes the connection).
                if "error" in reply:
                    print(f"\n! {reply.get('code')}: {reply['error']}\n> ", end="", flush=True)
                    continue
                # The session id is the server's; printing it once is how you
                # learn which conversation this credential names.
                print(f"\n< {reply['text']}\n> ", end="", flush=True)
            print("\nthe server closed the connection")

        # A refused hello is closed with nothing sent back, so a connection
        # that ends here means the token was not accepted; the one exception
        # is the 404 line for a --conversation that is not open.
        threading.Thread(target=listen, daemon=True).start()

        try:
            while True:
                what = input("> ").strip()
                if not what:
                    continue
                stream.write(json.dumps({"text": what}) + "\n")
                stream.flush()
        except (EOFError, KeyboardInterrupt):
            print()


def request_mode(base: str, token: str, text: str, conversation: Optional[str]) -> None:
    """One message, one reply, nothing held open."""
    body = {"text": text}
    if conversation:
        body["conversation"] = conversation
    request = urllib.request.Request(
        base.rstrip("/") + "/v1/messages",
        data=json.dumps(body).encode(),
        headers={"authorization": f"Bearer {token}", "content-type": "application/json"},
    )
    try:
        with urllib.request.urlopen(request) as response:
            answered = json.load(response)
        print(answered["text"])
    except urllib.error.HTTPError as e:
        # 504 is not a failure: the turn is still running, and its answer is
        # in the log and on any chat window holding the session. A 404 with
        # "no such conversation": --conversation names none that is open.
        detail = e.read().decode(errors="replace")
        print(f"{e.code}: {detail}", file=sys.stderr)
        sys.exit(1)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["socket", "request"])
    parser.add_argument("text", nargs="?", help="what to say, in request mode")
    parser.add_argument("--token", required=True, help="a token this company's back end minted")
    parser.add_argument("--host", default=DEFAULT_SOCKET[0])
    parser.add_argument("--port", type=int, default=DEFAULT_SOCKET[1])
    parser.add_argument("--http", default=DEFAULT_HTTP)
    parser.add_argument(
        "--conversation",
        help="one of the customer's open conversations (c2, c3, ...); left out: the default one",
    )
    args = parser.parse_args()

    if args.mode == "socket":
        socket_mode(args.host, args.port, args.token, args.conversation)
    else:
        if not args.text:
            parser.error("request mode needs something to say")
        request_mode(args.http, args.token, args.text, args.conversation)


if __name__ == "__main__":
    main()
