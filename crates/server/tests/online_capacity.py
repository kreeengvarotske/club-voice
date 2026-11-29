"""Exercise a full online voice room with generated audio and no audio devices."""

from contextlib import ExitStack
from pathlib import Path
from subprocess import check_output
from tempfile import TemporaryDirectory
from time import monotonic, sleep
import argparse
import json

from online_smoke import PASSWORD, certificate, finished, ready, rejected, start, tone


def windows_process_stats(processes):
    ids = ",".join(str(process.pid) for process in processes)
    command = (
        f"Get-Process -Id {ids} | Select-Object Id,CPU,WorkingSet64 "
        "| ConvertTo-Json -Compress"
    )
    rows = json.loads(check_output(
        ["powershell.exe", "-NoProfile", "-Command", command], text=True, timeout=8,
    ))
    return {row["Id"]: row for row in rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--openssl", default="openssl")
    parser.add_argument("--windows-resources", action="store_true")
    options = parser.parse_args()
    with TemporaryDirectory(prefix="club-voice-capacity-") as temp, ExitStack() as stack:
        cert, key = certificate(options.openssl, Path(temp), "host")
        host = start(stack, "online_host", ["127.0.0.1:0", cert, key], PASSWORD + "\n")
        address = ready(host, "Online voice listening on ").split()[0]
        peers = []
        for index in range(16):
            peer = tone(stack, address, cert, f"Player {index + 1}", seconds=15)
            ready(peer, "READY")
            peers.append(peer)
        rejected(tone(stack, address, cert, "Room overflow"), "online room is full")
        print("PASS: 16 simultaneous admissions; 17th rejected", flush=True)

        if options.windows_resources:
            processes = [host, *peers]
            before = windows_process_stats(processes)
            started = monotonic()
            sleep(4)
            after = windows_process_stats(processes)
            elapsed = monotonic() - started
            for label, group in (("Host", [host]), ("Client range", peers)):
                cpu = [
                    (after[p.pid]["CPU"] - before[p.pid]["CPU"]) / elapsed * 100
                    for p in group
                ]
                memory = [after[p.pid]["WorkingSet64"] / (1024 * 1024) for p in group]
                print(f"{label}: CPU {min(cpu):.1f}-{max(cpu):.1f}% of one logical core; "
                      f"working set {min(memory):.1f}-{max(memory):.1f} MiB")

        reports = []
        for peer in peers:
            report = finished(peer)
            stats = {
                key: int(value) for key, value in
                (field.split("=", 1) for field in report.split() if "=" in field)
            }
            if stats["streams_heard"] != 15 or stats["rendered_real_frames"] <= 0:
                raise RuntimeError(f"peer did not play all 15 incoming streams: {report}")
            reports.append(stats)
        latencies = [stats["send_to_render_p95_ms"] for stats in reports]
        queue_full = sum(stats["playback_queue_full"] for stats in reports)
        print("PASS: every client rendered all 15 remote streams")
        print(f"Send-to-render p95 across clients: {min(latencies)}-{max(latencies)} ms; "
              f"playback queue overflows combined: {queue_full}")


if __name__ == "__main__":
    main()
