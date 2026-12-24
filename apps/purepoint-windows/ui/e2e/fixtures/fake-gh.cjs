// GitHub's CLI for the fixture daemons: a copy of node called gh.exe loads this first
// (NODE_OPTIONS), so no spec reaches GitHub or the computer's own account. It answers the pull
// request watch's reads (crates/pu-engine/src/engine/pr_watch/gh.rs) with the open pull request in
// the temp HOME's fake-gh.json, which every branch then has, or with none.
const { existsSync, readFileSync, writeSync } = require('node:fs');
const { homedir } = require('node:os');
const { basename, join } = require('node:path');

if (basename(process.execPath).toLowerCase() === 'gh.exe') {
  const repo = 'e2e/project';
  const file = join(homedir(), 'fake-gh.json');
  const pullRequest = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : null;
  const none = { nodes: [] };
  const answer = () => {
    if (process.argv.includes('nameWithOwner')) return { nameWithOwner: repo };
    if (process.argv.some((arg) => arg.startsWith('head='))) {
      const found = { ...pullRequest, headRepository: { nameWithOwner: repo } };
      return {
        data: { repository: { pullRequests: { nodes: pullRequest === null ? [] : [found] } } },
      };
    }
    return {
      data: {
        viewer: { login: 'e2e' },
        repository: {
          collaborators: null,
          pullRequest: pullRequest && {
            ...pullRequest,
            state: 'OPEN',
            mergeable: 'MERGEABLE',
            headRefOid: 'e2e',
            commits: none,
            reviews: none,
            reviewThreads: none,
            comments: none,
          },
        },
      },
    };
  };
  // Before node looks for a script named after gh's first argument.
  writeSync(1, JSON.stringify(answer()));
  process.exit(0);
}
