"""Run the database fault tests with a disposable, offline PostgreSQL container.

No production configuration, ports, mounts, credentials or external Docker networks.
Required --registry-volume reuses an existing Cargo registry read-only.
"""
import argparse
from pathlib import Path
import re
import subprocess
import time


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--docker", default="docker")
    parser.add_argument("--registry-volume", required=True)
    parser.add_argument("--target-volume")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1] / "services/platform/hdm-data"

    def docker(*cmd, capture=False):
        proc = subprocess.run([args.docker, *cmd], check=True, text=True,
                              stdout=subprocess.PIPE if capture else None)
        if capture:
            return proc.stdout.strip()

    def mount(p):
        if args.docker.endswith(".exe") and str(p).startswith("/mnt/"):
            return subprocess.check_output(["wslpath", "-w", str(p)], text=True).strip()
        return str(p)

    cargo = ["run", "--rm", "--cpus", "3", "-v", mount(root)+":/src:ro",
             "-w", "/src", "-e", "CARGO_TARGET_DIR=/target"]
    for name, dest in [(args.registry_volume, "/usr/local/cargo/registry:ro"),
                       (args.target_volume, "/target")]:
        if name:
            if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]+", name):
                raise ValueError("Use a Docker volume name")
            cargo.extend(["-v", name+":"+dest])
    # The database never joins a bridge. Trust is limited to this network namespace.
    pg = docker("run", "--rm", "--network", "none", "-d", "--tmpfs",
                "/var/lib/postgresql:rw", "-e", "POSTGRES_HOST_AUTH_METHOD=trust",
                "postgres:18-alpine", capture=True)
    try:
        for _ in range(40):
            try:
                docker("exec", pg, "pg_isready", "-h", "localhost", "-U", "postgres", capture=True)
                break
            except subprocess.CalledProcessError:
                time.sleep(1)
        else:
            raise TimeoutError("isolated postgres startup")
        sql = ["exec", pg, "psql", "-h", "localhost", "-U", "postgres", "-v", "ON_ERROR_STOP=1"]
        docker(*sql, "-c", "CREATE DATABASE hdm_test")
        docker(*sql, "-d", "hdm_test", "-c",
               "CREATE SCHEMA hdm; CREATE ROLE hdm_files LOGIN; GRANT USAGE ON SCHEMA hdm TO hdm_files")
        docker(*cargo, "--network", "container:"+pg, "-e", "HDM_ISOLATED_TEST=1",
               "rust:1.88-bookworm", "cargo", "test", "--locked", "--offline", "-j3", "--",
               "--include-ignored", "--test-threads=1")
    finally:
        docker("stop", "--time", "2", pg)


if __name__ == "__main__":
    main()
