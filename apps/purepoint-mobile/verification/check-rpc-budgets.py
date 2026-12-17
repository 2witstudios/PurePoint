"""Compare fleet and fixed workspace receipt deadlines with actual bridge stage caps."""
from pathlib import Path
import re
import sys

root = Path(__file__).resolve().parents[1]
bridge = Path(sys.argv[1]) if len(sys.argv) > 1 else root / "bridge"
terminals = (bridge / "terminals.js").read_text()
daemon = (bridge / "daemon.js").read_text()
workspace = (bridge / "workspace.js").read_text()
layout = (bridge / "workspace-layout.js").read_text()
timing = (root.parent / "shared/AgentControl/BridgeWire.swift").read_text().split("enum MobileRPCTiming", 1)[1]
fleet = terminals.split('if (r.op === "agents") {', 1)[1].split('if (r.op === "terminal.open"', 1)[0]
limit = int(re.search(r"machines.length > (\d+)", fleet)[1])
batch = int(re.search(r"offset \+= (\d+)", fleet)[1])
timeouts = {int(value) for value in re.findall(r"timeout = (\d+)", daemon)}
assert len(timeouts) == 1, "Review daemon stages when per-request deadlines change"
request_ms = timeouts.pop()
inspection = daemon.split("async function inspect(", 1)[1].split("\n}\n", 1)[0]
inspection_stages = inspection.count("await daemonRequest(")
assert inspection_stages == 2, "Review health and agents inventory sequence"
metadata = workspace.split("export async function projectMetadata", 1)[1].split("const complete", 1)[0]
assert 'Promise.allSettled([' in metadata and 'query("projects")' in metadata and 'query("worktrees")' in metadata
# Saved layouts load in the same stage, each read shorter than a daemon request.
assert "savedWorkspaces(machine, agentsInventory?.projects, signal)" in metadata.split("Promise.allSettled([", 1)[1].split("]);", 1)[0]
saved_layouts = workspace.split("async function savedWorkspaces", 1)[1].split("export async function projectMetadata", 1)[0]
assert int(re.search(r"timeout: (\d+)", saved_layouts)[1]) < int(re.search(r"timeout = (\d+)", daemon)[1])
assert saved_layouts.count("await ") == 2 and "Promise.all(" in saved_layouts, "Review saved layout reads: one parallel stage"
batches = (limit + batch - 1) // batch
fleet_ms = batches * (inspection_stages + 1) * request_ms
# Missing an agents-specific case uses the generic 35-second deadline.
match = re.search(r'case "agents": return ([\d_]+)', timing)
agents_ms = int(match[1].replace("_", "")) // 1_000_000 if match else 35_000
assert agents_ms >= fleet_ms + 30_000, (agents_ms, fleet_ms, "Agents receipt needs transport/projection margin")
phone_ms = {operation: int(value.replace("_", "")) // 1_000_000 for operation, value in re.findall(r'case "([^"]+)": return ([\d_]+)', timing)}
# The exact fixed dispatcher must preserve the full confirmed-prompt window.
# These are operational socket caps; unusually slow daemon git/FS work may
# continue after timeout and must remain uncertain, never automatically replayed.
dispatch = re.search(r'timeout:\s*r\.op === "workspace.spawn"\s*\?\s*(\d+)\s*:\s*(\d+)', workspace)
assert dispatch, "Review operation-specific workspace dispatch caps"
spawn_dispatch_ms, short_dispatch_ms = map(int, dispatch.groups())
assert (spawn_dispatch_ms, short_dispatch_ms) == (360_000, 65_000)
catalog = workspace.split("const catalog = async", 1)[1].split("const request = async", 1)[0]
catalog_stages = catalog.count("await daemonRequest(")
assert catalog_stages == 2, "Review GetConfig/ListAgentDefs catalog preflight"
# Read global Projects, scope the inventory in one parallel stage, then recheck
# global membership. Removal and reorder only need global Projects and health.
scoped = workspace.split("const [worktrees, agents, health]", 1)[1].split("check();", 1)[0]
assert "Promise.all([" in scoped
assert 'scopedInventory(machine, "worktrees"' in scoped
assert 'scopedInventory(machine, "agents"' in scoped
assert re.search(r'daemonRequest\(\s*machine\.socket,\s*\{ type: "health" \}', scoped)
target_ms = 3 * request_ms
global_management_ms = 2 * request_ms
catalog_ms = catalog_stages * request_ms
layout_request_ms = int(re.search(r"timeout:\s*(\d+),\s*maxFrameBytes", workspace)[1])
layout_attempts = int(re.search(r"attempt < (\d+)", layout)[1])
# Include both anchor checks and the post-spawn registration recheck.
placement_ms = 3 * request_ms + (1 + 3 * layout_attempts) * layout_request_ms
matrix = {
    "workspace.spawn": (target_ms + catalog_ms + spawn_dispatch_ms + placement_ms, 440_000),
    "workspace.terminal": (target_ms + catalog_ms + short_dispatch_ms + placement_ms, 145_000),
    "workspace.createWorktree": (target_ms + short_dispatch_ms, 100_000),
    "workspace.rename": (target_ms + short_dispatch_ms, 100_000),
    "workspace.stop": (target_ms + short_dispatch_ms, 100_000),
    "workspace.removeProject": (global_management_ms + short_dispatch_ms, 100_000),
    # Global Projects, then the membership recheck before dispatch (no health read).
    "workspace.migrateWorktrees": (global_management_ms + short_dispatch_ms, 100_000),
    "workspace.removeWorktreeLocal": (target_ms + short_dispatch_ms, 100_000),
    "workspace.reorderProjects": (global_management_ms + short_dispatch_ms, 100_000),
    "workspace.catalog": (target_ms + catalog_ms, 35_000),
    "workspace.inventory": (target_ms, 35_000),
    "workspace.layout": (target_ms + request_ms + layout_request_ms, 35_000),
    "workspace.selectTab": (target_ms + request_ms + 3 * layout_attempts * layout_request_ms, 50_000),
}
# Browser streams: open reads the project list, then attaches; the attach waits at most
# connectDaemon's default deadline (no override) for `browser_attached`. The other browser
# operations write one line to the open stream and answer at once.
browsers = (bridge / "browsers.js").read_text()
browser_open = browsers.split("const open = async", 1)[1].split("const request = async", 1)[0]
assert "timeout" not in browser_open.split("connectDaemon(", 1)[1].split("onFrame", 1)[0], "Review the browser attach deadline"
assert browser_open.count("await ") == 3, "Review browser.open stages: resolve, project check, attach"
matrix["browser.open"] = (2 * request_ms, 35_000)
for operation in ["browser.ack", "browser.input", "browser.resize", "browser.control", "browser.navigate", "browser.history", "browser.close"]:
    matrix[operation] = (0, 35_000)
for operation, (bridge_ms, expected_phone_ms) in matrix.items():
    assert phone_ms.get(operation, 35_000) == expected_phone_ms, (operation, "Exact receipt deadline mismatch")
    assert expected_phone_ms >= bridge_ms + 5_000, (operation, bridge_ms, "Reserve transport/projection margin")
for operation in ["workspace.operation", "sync"]:
    assert phone_ms.get(operation, 35_000) == 35_000, (operation, "Unrelated/read calls retain generic deadline")
assert not re.search(r'hasPrefix|startsWith', timing), "Do not widen arbitrary workspace operations"
assert 'case "agent.prompt": return 390_000_000_000' in timing
assert 'default: return 35_000_000_000' in timing
print("Workspace receipt matrix passed: " + "; ".join(f"{op} bridgewait{budget}ms/phone{phone}ms" for op, (budget, phone) in matrix.items()))
print(f"RPC budget checks passed: {limit} machines / {batch} concurrent = {batches} batches; fleet {fleet_ms}ms, offline {batches * request_ms}ms, agents receipt {agents_ms}ms; prompt390s/generic35s unchanged")
