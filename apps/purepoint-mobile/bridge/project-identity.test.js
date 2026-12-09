import test from "node:test";
import assert from "node:assert/strict";
import { projectIdentity, worktreeProjectId } from "./project-identity.js";

const head = "0123456789abcdef0123456789abcdef01234567";
const reported = {
  project_root: "/Users/me/purepoint",
  name: "purepoint",
  available: true,
  counts: {},
  project_id: "p-abcdefghijklmnop",
  remote_key: "github.com/2witstudios/purepoint",
  remote_url: "git@github.com:2witstudios/purepoint.git",
  default_branch: "main",
  current_branch: "pu/hub",
  head,
};

test("given a protocol 23 entry, the identity fields pass through in camelCase", () => {
  assert.deepEqual(projectIdentity(reported), {
    projectId: "p-abcdefghijklmnop",
    remoteKey: "github.com/2witstudios/purepoint",
    remoteUrl: "git@github.com:2witstudios/purepoint.git",
    defaultBranch: "main",
    currentBranch: "pu/hub",
    head,
  });
});

test("given a repository with no remote, the local ID and the reason pass through", () => {
  assert.deepEqual(
    projectIdentity({ project_id: "l-qrstuvwxyz234567", git_identity_error: "not a git repository" }),
    { projectId: "l-qrstuvwxyz234567", gitIdentityError: "not a git repository" },
  );
});

test("given a daemon older than 23, there is no identity, so the phone keeps today's grouping", () => {
  assert.equal(projectIdentity({ project_root: "/a", name: "a", available: true, counts: {} }), undefined);
  assert.equal(projectIdentity(null), undefined);
  assert.equal(worktreeProjectId({ project_root: "/a", id: "wt-1" }), undefined);
});

test("given a malformed field, only that field is dropped", () => {
  const identity = projectIdentity({
    ...reported,
    project_id: "p-NOTBASE32!!",
    head: "abc",
    current_branch: "bad\nbranch",
    remote_key: 7,
    default_branch: "x".repeat(5000),
  });
  assert.deepEqual(identity, {
    remoteUrl: "git@github.com:2witstudios/purepoint.git",
  });
  assert.equal(projectIdentity({ project_id: "q-abcdefghijklmnop" }), undefined);
});

test("given a detached HEAD, there is no current branch and the head passes through", () => {
  const { current_branch, ...detached } = reported;
  const identity = projectIdentity(detached);
  assert.equal(identity.currentBranch, undefined);
  assert.equal(identity.head, head);
});

test("given a worktree entry, its owning project ID passes through when well formed", () => {
  assert.equal(worktreeProjectId({ project_id: "p-abcdefghijklmnop" }), "p-abcdefghijklmnop");
  assert.equal(worktreeProjectId({ project_id: "/Users/me/purepoint" }), undefined);
});

test("given repo_name (C1 Rev 2.1.2), it passes through in its original case", () => {
  assert.equal(projectIdentity({ ...reported, repo_name: "PurePoint" }).repoName, "PurePoint");
  assert.equal(projectIdentity({ ...reported, repo_name: "a/b" }).repoName, undefined);
  assert.equal(projectIdentity({ ...reported, repo_name: "" }).repoName, undefined);
  assert.equal("repoName" in projectIdentity(reported), false);
});
