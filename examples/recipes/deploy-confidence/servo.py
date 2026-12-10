#!/usr/bin/env python3
"""Point a hobby servo at the deploy confidence: 0 degrees is no confidence, 180 is all of it.

    python3 servo.py /dev/ttyUSB0       # writes "<angle>\\n" to the serial port on every change
    python3 servo.py --dry-run          # run in a repository; prints the angle instead of writing it
"""
import argparse
import os

from libbeachcomber import Client


def angle(score):
    return round(max(0, min(100, score)) * 1.8)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("port", nargs="?", default="/dev/ttyUSB0")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--repo", default=os.getcwd(), help="the repository to read confidence for")
    ap.add_argument("--stop-after", type=int, help="exit after this many angles")
    args = ap.parse_args()
    port = None if args.dry_run else open(args.port, "wb", buffering=0)
    sent = 0
    with Client().watch("confidence.score", cwd=args.repo) as stream:
        for event in stream:  # one event now, then one each time the score changes
            if not isinstance(event.data, (int, float)):
                continue
            if port:
                port.write(f"{angle(event.data)}\n".encode())
            else:
                print(angle(event.data), flush=True)
            sent += 1
            if sent == args.stop_after:
                break


if __name__ == "__main__":
    main()
