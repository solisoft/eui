"""Start a dedicated EUI process and save only its structural trace."""
import argparse
import os
from pathlib import Path
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new .euitrace file")
    parser.add_argument("command", nargs=argparse.REMAINDER, help="eui [options] URL")
    args = parser.parse_args()
    if not args.command:
        parser.error("provide the client command, e.g. eui https://eui.solisoft.net")
    env = dict(os.environ, EUI_DEVTOOLS="1", EUI_STANDALONE="1")
    count = 0
    try:
        # Keep stderr diagnostics on the terminal. They can contain personal
        # data and do not belong in a trace. Never overwrite another run.
        with open(args.output, "xb", opener=private_file) as trace:
            with subprocess.Popen(args.command, env=env, stderr=subprocess.PIPE) as client:
                for line in client.stderr:
                    if line.startswith(b"EUI-DT1 {"):
                        trace.write(line)
                        count += 1
                    elif line.startswith(b"EUI-DT1 limit "):
                        trace.write(line)
                        print("DevTools recording limit reached.", file=sys.stderr)
                    else:
                        sys.stderr.buffer.write(line)
                status = client.wait()
    except OSError as exc:
        parser.error(str(exc))
    if not count:
        print("No frames recorded. Check that the client includes DevTools.", file=sys.stderr)
        return status or 1
    print(f"{count} frames in {args.output}. Open tools/devtools/index.html.", file=sys.stderr)
    return status


def private_file(path, flags):
    return os.open(path, flags, 0o600)


if __name__ == "__main__":
    sys.exit(main())
