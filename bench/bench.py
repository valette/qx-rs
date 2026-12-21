#!/usr/bin/env python3
"""
Benchmark suite comparing the standard Node.js Qooxdoo compiler (`npx qx`)
against the standalone Rust compiler (`qx-rs`) across public GitHub projects.

Creates two subdirectories under the bench directory:
  <bench_dir>/qx/      - standard `npx qx` checkouts & builds
  <bench_dir>/qx-rs/   - `qx-rs` checkouts & builds
  <bench_dir>/logs/    - full stdout/stderr logs per project & step
  <bench_dir>/results.{json,md} - structured results and comparison table
"""

from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import subprocess
import sys
import time
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import List, Optional

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
DEFAULT_QX_RS_BIN = REPO_ROOT / "target" / "release" / "qx-rs"


@dataclass(frozen=True)
class Project:
    name: str
    url: str
    subdir: str = "."
    large: bool = False


PROJECTS: List[Project] = [
    Project("qxl.widgetbrowser", "https://github.com/qooxdoo/qxl.widgetbrowser.git"),
    Project("qxl.demobrowser", "https://github.com/qooxdoo/qxl.demobrowser.git"),
    Project("qxl.apiviewer", "https://github.com/qooxdoo/qxl.apiviewer.git"),
    Project("qxl.playground", "https://github.com/qooxdoo/qxl.playground.git"),
    Project("qxl.packagebrowser", "https://github.com/qooxdoo/qxl.packagebrowser.git"),
    Project("qxl.mobileshowcase", "https://github.com/qooxdoo/qxl.mobileshowcase.git"),
    Project("qxl.dialog", "https://github.com/qooxdoo/qxl.dialog.git"),
    Project("desk-ui", "https://github.com/valette/desk-ui.git"),
    Project(
        "osparc-simcore",
        "https://github.com/ITISFoundation/osparc-simcore.git",
        subdir="services/static-webserver/client",
        large=True,
    ),
]


@dataclass
class StepResult:
    ok: bool
    seconds: float
    returncode: int
    log_path: str
    error_tail: Optional[str] = None


def run_cmd(
    cmd: List[str],
    cwd: Path,
    log_file: Path,
    dry_run: bool = False,
    timeout: Optional[int] = None,
) -> StepResult:
    if dry_run:
        print(f"  [dry-run] (cd {cwd}) {' '.join(cmd)}")
        return StepResult(ok=True, seconds=0.0, returncode=0, log_path=str(log_file))

    log_file.parent.mkdir(parents=True, exist_ok=True)
    t0 = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(cwd),
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            errors="replace",
            timeout=timeout,
            env=os.environ.copy(),
        )
        elapsed = time.perf_counter() - t0
        output = proc.stdout or ""
        log_file.write_text(output, encoding="utf-8", errors="replace")
        err_tail = None
        if proc.returncode != 0:
            lines = [ln for ln in output.splitlines() if ln.strip()]
            err_tail = "\n".join(lines[-8:]) if lines else f"exit {proc.returncode}"
        return StepResult(
            ok=proc.returncode == 0,
            seconds=elapsed,
            returncode=proc.returncode,
            log_path=str(log_file),
            error_tail=err_tail,
        )
    except subprocess.TimeoutExpired as exc:
        elapsed = time.perf_counter() - t0
        out = (exc.stdout or b"").decode("utf-8", errors="replace") if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        log_file.write_text(out + f"\n[TIMEOUT after {timeout}s]\n", encoding="utf-8", errors="replace")
        return StepResult(
            ok=False,
            seconds=elapsed,
            returncode=-1,
            log_path=str(log_file),
            error_tail=f"Timed out after {timeout}s",
        )
    except FileNotFoundError as exc:
        elapsed = time.perf_counter() - t0
        log_file.write_text(str(exc) + "\n", encoding="utf-8")
        return StepResult(
            ok=False,
            seconds=elapsed,
            returncode=-1,
            log_path=str(log_file),
            error_tail=str(exc),
        )


def format_seconds(val: Optional[float]) -> str:
    if val is None:
        return "—"
    return f"{val:.2f}"


def build_markdown_report(
    projects: List[Project],
    results: dict,
    steps: List[str],
) -> str:
    lines = [
        "# Qooxdoo Compiler Benchmark: `qx` vs `qx-rs`",
        "",
        "| Project | Step | `qx` (s) | `qx-rs` (s) | Speedup | Status |",
        "| :--- | :--- | ---: | ---: | ---: | :--- |",
    ]

    totals = {s: {"qx": 0.0, "qx-rs": 0.0, "speedups": []} for s in steps}

    for proj in projects:
        for step in steps:
            r_qx = results.get("qx", {}).get(proj.name, {}).get(step)
            r_rs = results.get("qx-rs", {}).get(proj.name, {}).get(step)
            qx_s = r_qx["seconds"] if r_qx and r_qx["ok"] else None
            rs_s = r_rs["seconds"] if r_rs and r_rs["ok"] else None

            if qx_s is not None and rs_s is not None:
                if rs_s > 0:
                    sp = qx_s / rs_s
                    sp_str = f"{sp:.1f}x"
                    totals[step]["speedups"].append(sp)
                else:
                    sp_str = "—"
                status = "OK"
                totals[step]["qx"] += qx_s
                totals[step]["qx-rs"] += rs_s
            elif qx_s is None and rs_s is None:
                sp_str = "—"
                status = "BOTH FAILED"
            elif qx_s is None:
                sp_str = "—"
                status = "qx FAILED"
            else:
                sp_str = "—"
                status = "qx-rs FAILED"

            lines.append(
                f"| `{proj.name}` | `{step}` | {format_seconds(qx_s)} | {format_seconds(rs_s)} | {sp_str} | {status} |"
            )

    lines.append("")
    lines.append("## Totals (passing pairs only)")
    lines.append("")
    lines.append("| Step | Pairs | Total `qx` (s) | Total `qx-rs` (s) | Geo-Mean Speedup |")
    lines.append("| :--- | ---: | ---: | ---: | ---: |")
    for step in steps:
        sps = totals[step]["speedups"]
        if sps:
            geomean = math.exp(sum(math.log(x) for x in sps) / len(sps))
            gm_str = f"{geomean:.1f}x"
        else:
            gm_str = "—"
        lines.append(
            f"| `{step}` | {len(sps)} | {totals[step]['qx']:.2f} | {totals[step]['qx-rs']:.2f} | {gm_str} |"
        )
    lines.append("")
    return "\n".join(lines)


def prepare_project(
    compiler: str,
    proj: Project,
    compiler_dir: Path,
    logs_dir: Path,
    reset: bool,
    skip_install: bool,
    dry_run: bool,
    timeout: Optional[int],
) -> Optional[Path]:
    checkout_dir = compiler_dir / proj.name
    if reset and checkout_dir.exists():
        print(f"  [{compiler}] removing {checkout_dir}")
        if not dry_run:
            shutil.rmtree(checkout_dir)

    if not checkout_dir.exists():
        print(f"  [{compiler}] cloning {proj.name}...")
        res = run_cmd(
            ["git", "clone", "--depth", "1", proj.url, str(checkout_dir)],
            cwd=compiler_dir,
            log_file=logs_dir / compiler / proj.name / "clone.log",
            dry_run=dry_run,
            timeout=timeout,
        )
        if not res.ok:
            print(f"  [{compiler}] clone FAILED for {proj.name}: {res.error_tail}")
            return None

    work_dir = checkout_dir / proj.subdir
    if not dry_run and not work_dir.is_dir():
        print(f"  [{compiler}] missing project subdir: {work_dir}")
        return None

    if not skip_install:
        if dry_run or (work_dir / "package.json").is_file():
            print(f"  [{compiler}] npm install ({proj.name})...")
            res = run_cmd(
                ["npm", "install", "--no-audit", "--no-fund"],
                cwd=work_dir,
                log_file=logs_dir / compiler / proj.name / "npm-install.log",
                dry_run=dry_run,
                timeout=timeout,
            )
            if not res.ok:
                print(f"  [{compiler}] npm install FAILED for {proj.name}: {res.error_tail}")
                return None

        # Many official qxl.* repos have no package.json (or omit @qooxdoo/framework),
        # assuming a global `qx` CLI. Install @qooxdoo/framework@7.9.4 locally with --no-save
        # so both `npx qx` and `qx-rs` can find it cleanly.
        qx_manifest = work_dir / "node_modules" / "@qooxdoo" / "framework" / "Manifest.json"
        if dry_run or not qx_manifest.is_file():
            print(f"  [{compiler}] installing @qooxdoo/framework@7.9.4 ({proj.name})...")
            res = run_cmd(
                ["npm", "install", "--no-save", "--no-audit", "--no-fund", "@qooxdoo/framework@7.9.4"],
                cwd=work_dir,
                log_file=logs_dir / compiler / proj.name / "npm-install-qx.log",
                dry_run=dry_run,
                timeout=timeout,
            )
            if not res.ok:
                print(f"  [{compiler}] @qooxdoo/framework install FAILED for {proj.name}: {res.error_tail}")
                return None

        # Ensure qx_packages/ and qx-lock.json exist before timed builds.
        # Many repos (like desk-ui) gitignore qx-lock.json and only declare deps in Manifest.json.
        if dry_run or (work_dir / "qx-lock.json").is_file() or (work_dir / "Manifest.json").is_file():
            print(f"  [{compiler}] npx qx pkg update ({proj.name})...")
            run_cmd(
                ["npx", "--no-install", "qx", "pkg", "update"],
                cwd=work_dir,
                log_file=logs_dir / compiler / proj.name / "qx-pkg-update.log",
                dry_run=dry_run,
                timeout=timeout,
            )
            print(f"  [{compiler}] npx qx pkg install ({proj.name})...")
            res = run_cmd(
                ["npx", "--no-install", "qx", "pkg", "install"],
                cwd=work_dir,
                log_file=logs_dir / compiler / proj.name / "qx-pkg-install.log",
                dry_run=dry_run,
                timeout=timeout,
            )
            if not res.ok:
                print(
                    f"  [{compiler}] warning: qx pkg install failed for {proj.name} (continuing): {res.error_tail}"
                )

    return work_dir


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(
        description="Benchmark `npx qx` vs `qx-rs` across public GitHub Qooxdoo projects."
    )
    p.add_argument(
        "--dir",
        type=Path,
        default=SCRIPT_DIR,
        help="Bench root directory containing `qx/` and `qx-rs/` subdirs (default: qx-rs/bench)",
    )
    p.add_argument(
        "--qx-rs",
        type=Path,
        default=DEFAULT_QX_RS_BIN,
        help="Path to the compiled `qx-rs` binary",
    )
    p.add_argument(
        "--only",
        type=str,
        default=None,
        help="Comma-separated subset of project names to benchmark",
    )
    p.add_argument(
        "--skip",
        type=str,
        default=None,
        help="Comma-separated project names to skip",
    )
    p.add_argument(
        "--include-large",
        action="store_true",
        help="Include very large monorepo projects (e.g. osparc-simcore)",
    )
    p.add_argument(
        "--skip-install",
        action="store_true",
        help="Skip `npm install` and `qx pkg install` (reuse existing node_modules)",
    )
    p.add_argument(
        "--reset",
        action="store_true",
        help="Delete and re-clone existing project checkouts",
    )
    p.add_argument(
        "--timeout",
        type=int,
        default=600,
        help="Per-step timeout in seconds (default: 600)",
    )
    p.add_argument(
        "--dry-run",
        action="store_true",
        help="Print all commands without cloning or executing anything",
    )
    return p.parse_args()


def main() -> int:
    args = parse_args()
    bench_dir = args.dir.resolve()
    qx_dir = bench_dir / "qx"
    qx_rs_dir = bench_dir / "qx-rs"
    logs_dir = bench_dir / "logs"

    if not args.dry_run:
        qx_dir.mkdir(parents=True, exist_ok=True)
        qx_rs_dir.mkdir(parents=True, exist_ok=True)
        logs_dir.mkdir(parents=True, exist_ok=True)

    qx_rs_bin = args.qx_rs.resolve()
    if not args.dry_run and not qx_rs_bin.is_file():
        print(f"ERROR: qx-rs binary not found at {qx_rs_bin}", file=sys.stderr)
        print("Build it first with: cargo build --release --workspace", file=sys.stderr)
        return 1

    only_set = (
        {x.strip() for x in args.only.split(",") if x.strip()} if args.only else None
    )
    skip_set = (
        {x.strip() for x in args.skip.split(",") if x.strip()} if args.skip else set()
    )

    selected = [
        proj
        for proj in PROJECTS
        if (args.include_large or not proj.large)
        and (only_set is None or proj.name in only_set)
        and proj.name not in skip_set
    ]
    if not selected:
        print("ERROR: no projects selected.", file=sys.stderr)
        return 1

    steps = ["source", "build", "deploy"]
    results: dict = {"qx": {}, "qx-rs": {}}

    print(f"Bench dir : {bench_dir}")
    print(f"qx-rs bin : {qx_rs_bin}")
    print(f"Projects  : {', '.join(p.name for p in selected)}\n")

    for compiler, compiler_dir in [("qx", qx_dir), ("qx-rs", qx_rs_dir)]:
        print(f"=== Compiler: {compiler} ({compiler_dir}) ===")
        for proj in selected:
            print(f"\n--- Project: {proj.name} ---")
            work_dir = prepare_project(
                compiler=compiler,
                proj=proj,
                compiler_dir=compiler_dir,
                logs_dir=logs_dir,
                reset=args.reset,
                skip_install=args.skip_install,
                dry_run=args.dry_run,
                timeout=args.timeout,
            )
            results[compiler][proj.name] = {}
            if work_dir is None:
                continue

            if compiler == "qx":
                cmds = {
                    "source": ["npx", "--no-install", "qx", "compile", "--target", "source", "--clean"],
                    "build": ["npx", "--no-install", "qx", "compile", "--target", "build", "--clean"],
                    "deploy": ["npx", "--no-install", "qx", "deploy", "--clean", "--out", "compiled/dist"],
                }
            else:
                cmds = {
                    "source": [str(qx_rs_bin), "compile", "--target", "source", "--clean"],
                    "build": [str(qx_rs_bin), "compile", "--target", "build", "--clean"],
                    "deploy": [str(qx_rs_bin), "deploy", "--clean", "--out", "compiled/dist"],
                }

            for step in steps:
                print(f"  [{compiler}] {step} ({proj.name})...")
                res = run_cmd(
                    cmds[step],
                    cwd=work_dir,
                    log_file=logs_dir / compiler / proj.name / f"{step}.log",
                    dry_run=args.dry_run,
                    timeout=args.timeout,
                )
                results[compiler][proj.name][step] = asdict(res)
                if not args.dry_run:
                    status = "OK" if res.ok else f"FAIL (rc={res.returncode})"
                    print(f"    -> {status} in {res.seconds:.2f}s")

    report_md = build_markdown_report(selected, results, steps)
    print("\n" + report_md)

    if not args.dry_run:
        (bench_dir / "results.json").write_text(
            json.dumps(results, indent=2) + "\n", encoding="utf-8"
        )
        (bench_dir / "results.md").write_text(report_md, encoding="utf-8")
        print(f"Saved results to {bench_dir / 'results.json'} and {bench_dir / 'results.md'}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
