"""Run against release examples built with `online,media-smoke`. Needs OpenSSL."""

from contextlib import ExitStack
from pathlib import Path
from queue import Queue
from subprocess import PIPE, Popen, run
from tempfile import TemporaryDirectory
from threading import Thread
import argparse
import os


SERVER_NAME = "voice.test"
PASSWORD = "ephemeral-online-smoke-password"


def certificate(openssl, directory, label, name=SERVER_NAME):
    cert = directory / f"{label}.der"
    key_pem = directory / f"{label}.pem"
    key = directory / f"{label}-key.der"
    run([
        openssl, "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
        "-nodes", "-days", "1", "-subj", f"/CN={name}",
        "-addext", f"subjectAltName=DNS:{name}",
        "-addext", "basicConstraints=critical,CA:FALSE",
        "-outform", "DER", "-out", cert, "-keyout", key_pem,
    ], check=True, capture_output=True)
    run([
        openssl, "pkcs8", "-topk8", "-nocrypt", "-in", key_pem, "-outform", "DER", "-out", key,
    ], check=True, capture_output=True)
    return cert, key


def start(stack, binary, args, inputs, seconds=None, keep_input=False, env_overrides=None):
    root = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "release/examples"
    exe = root / (binary + (".exe" if os.name == "nt" else ""))
    env = dict(os.environ)
    if env_overrides is not None:
        env.update(env_overrides)
    if seconds is not None:
        env["CLUB_VOICE_PROBE_SECONDS"] = str(seconds)
    process = Popen([exe, *args], stdin=PIPE, stdout=PIPE, stderr=PIPE, encoding="utf-8", env=env)
    stack.callback(process.wait, timeout=5)
    stack.callback(process.kill)
    process.stdin.write(inputs)
    if keep_input:
        process.stdin.flush()
        stack.callback(process.stdin.close)
    else:
        process.stdin.close()
        process.stdin = None
    return process


def ready(process, marker):
    result = Queue(maxsize=1)
    Thread(target=lambda: result.put(process.stdout.readline().strip()), daemon=True).start()
    line = result.get(timeout=12)
    if marker not in line:
        details = process.stderr.read() if process.poll() is not None else "process still running"
        raise RuntimeError(f"expected {marker!r}, got {line!r}: {details}")
    return line.split(marker, 1)[1]


def tone(stack, address, cert, name, seconds=4, server_name=SERVER_NAME, password=PASSWORD):
    return start(stack, "headset_player", [
        "--join-online", address, server_name, cert, "--tone-peer",
    ], f"{name}\n{password}\n", seconds)


def rejected(peer, expected):
    stdout, stderr = peer.communicate(timeout=12)
    if peer.returncode == 0 or expected.lower() not in stderr.lower() or "READY" in stdout:
        raise RuntimeError(f"expected rejection {expected!r}: {stdout}\n{stderr}")


def finished(peer):
    stdout, stderr = peer.communicate(timeout=15)
    if peer.returncode or "streams_heard=" not in stdout or "rendered_real_frames=" not in stdout:
        raise RuntimeError(f"duplex tone failed: {stdout}\n{stderr}")
    return stdout.strip()


def text_peer(stack, address, cert, name):
    return start(stack, "headset_player", [
        "--join-online", address, SERVER_NAME, cert, "--text",
    ], f"{name}\n{PASSWORD}\n", keep_input=True)


def command(peer, line):
    peer.stdin.write(line + "\n")
    peer.stdin.flush()


def check_chat(stack, address, cert):
    first = text_peer(stack, address, cert, "Alice")
    second = text_peer(stack, address, cert, "Борис")
    ready(first, "READY: text only")
    ready(second, "READY: text only")
    message = "я" * 256  # Exactly 512 UTF-8 bytes.
    command(first, "/say invalid\x1b")
    command(first, "/say " + message)
    if ready(second, "[Alice] ") != message:
        raise RuntimeError("maximum-length chat message was not forwarded intact")
    command(second, "/say Reply ✓")
    if ready(first, "[Борис] ") != "Reply ✓":
        raise RuntimeError("chat reply or server-supplied author was incorrect")
    for peer in (first, second):
        command(peer, "quit")
        stdout, stderr = peer.communicate(timeout=8)
        if peer.returncode or "Microphone live" in stdout:
            raise RuntimeError(f"text-only departure failed: {stdout}\n{stderr}")
        if peer is first and "without control characters" not in stderr:
            raise RuntimeError("invalid text was not rejected")
    print("PASS: bidirectional Unicode chat and clean departure without opening audio devices")


def check_hosted(openssl, directory, stack):
    cert, key = certificate(openssl, directory, "hosted", name="localhost")
    trust = directory / "test-trust.pem"
    run([openssl, "x509", "-inform", "DER", "-in", cert, "-out", trust],
        check=True, capture_output=True)
    host = start(stack, "online_host", ["127.0.0.1:0", cert, key], PASSWORD + "\n")
    address = ready(host, "Online voice listening on ").split()[0]
    port = address.rsplit(":", 1)[1]

    def join(target, name):
        return start(stack, "headset_player", ["--join-hosted", target, "--tone-peer"],
                     f"{name}\n{PASSWORD}\n", seconds=5,
                     env_overrides={"SSL_CERT_FILE": str(trust), "SSL_CERT_DIR": ""})

    rejected(join(address, "Wrong hostname"), "certificate not valid for name")
    check = start(stack, "headset_player", ["--check-hosted", f"localhost:{port}"],
                  PASSWORD + "\n",
                  env_overrides={"SSL_CERT_FILE": str(trust), "SSL_CERT_DIR": ""})
    extended = os.environ.get("CLUB_VOICE_EXTENDED_CHECK") == "1"
    stdout, stderr = check.communicate(timeout=35 if extended else 15)
    if check.returncode or "PASS: hosted network check complete" not in stdout:
        raise RuntimeError(f"hosted network check failed: {stdout}\n{stderr}")
    if "PASS: rejoin, room list, UDP reply and clean departure" not in stdout:
        raise RuntimeError(f"hosted rejoin or UDP probe missing: {stdout}")
    if extended and stdout.count("Voice path: 20/20 PONG replies") != 2:
        raise RuntimeError(f"missing extended voice-path results: {stdout}")
    first = join(f"localhost:{port}", "Hosted Alice")
    ready(first, "READY")
    second = join(f"localhost:{port}", "Hosted Boris")
    ready(second, "READY")
    for peer in (first, second):
        if "streams_heard=1" not in finished(peer):
            raise RuntimeError("hosted client did not render the other speaker")
    print("PASS: hosted hostname and configured trust store verified, including hostname rejection")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--openssl", default="openssl")
    options = parser.parse_args()
    with TemporaryDirectory(prefix="club-voice-tls-") as temp, ExitStack() as stack:
        check_hosted(options.openssl, Path(temp), stack)
        cert, key = certificate(options.openssl, Path(temp), "host")
        untrusted_cert, _ = certificate(options.openssl, Path(temp), "wrong")
        host = start(stack, "online_host", ["127.0.0.1:0", cert, key], PASSWORD + "\n")
        address = ready(host, "Online voice listening on ").split()[0]
        rejected(tone(stack, address, untrusted_cert, "Untrusted"), "invalid peer certificate")
        rejected(tone(stack, address, cert, "Wrong name", server_name="other.test"),
                 "certificate not valid for name")
        rejected(tone(stack, address, cert, "Wrong password", password="incorrect-long-password"),
                 "online room password rejected")
        print("PASS: untrusted certificate, wrong server name and incorrect password rejected")

        first = tone(stack, address, cert, "Alice", seconds=12)
        ready(first, "READY")
        second = tone(stack, address, cert, "Bob")
        ready(second, "READY")
        third = tone(stack, address, cert, "Charlie")
        ready(third, "READY")
        fourth = tone(stack, address, cert, "Dana")
        ready(fourth, "READY")
        for peer in (second, third, fourth):
            report = finished(peer)
            if "streams_heard=3" not in report:
                raise RuntimeError(f"did not hear all three group members: {report}")
            print(report)
        print("PASS: four peers decoded independent speakers")
        second = tone(stack, address, cert, "Bob")
        ready(second, "READY")
        print(f"PASS: same-name rejoin\n{finished(second)}")
        first_report = finished(first)
        if "streams_heard=4" not in first_report:
            raise RuntimeError(f"peer replacement was not observed: {first_report}")
        print(first_report)

        check_chat(stack, address, cert)

        waiting_peer = tone(stack, address, cert, "Host shutdown", seconds=30)
        ready(waiting_peer, "READY")
        host.kill()
        host.wait(timeout=5)
        stdout, stderr = waiting_peer.communicate(timeout=22)
        if waiting_peer.returncode == 0 or "reconnect" not in stderr.lower():
            raise RuntimeError(f"host loss was not reported: {stdout}\n{stderr}")
        print("PASS: client reported host loss")


if __name__ == "__main__":
    main()
