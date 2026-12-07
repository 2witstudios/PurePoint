import '@testing-library/jest-dom/vitest';
import { cleanup, configure } from '@testing-library/react';
import { afterEach } from 'vitest';

// findBy and waitFor poll a condition until it holds; 1 s (the default) is too short on a loaded
// machine (CI, parallel suites), where a render plus a conversation poll can take longer. The
// ceiling only matters when a test fails: a passing condition returns as soon as it holds.
configure({ asyncUtilTimeout: 5_000 });

afterEach(() => {
  cleanup();
});
