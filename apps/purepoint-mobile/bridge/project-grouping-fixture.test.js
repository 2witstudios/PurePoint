// The shared project grouping table (MESH-ISSUE.17). The phone groups what the bridge relays, so
// every identity report in the table must reach the phone whole, in camelCase: a field the bridge
// dropped would group or title the checkout differently on the phone than on the desktops.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { projectIdentity, upstreamStatus } from "./project-identity.js";

const fixture = JSON.parse(
  readFileSync(
    new URL(
      "../../../docs/reference/fixtures/project-grouping/grouping.json",
      import.meta.url,
    ),
    "utf8",
  ),
);

const camel = (name) =>
  name.replace(/_([a-z])/g, (_, letter) => letter.toUpperCase());

/** The report as the phone should receive it: every non-empty field, renamed. */
function relayed(report) {
  if (report == null) return undefined;
  const identity = Object.fromEntries(
    Object.entries(report)
      .filter(([, value]) => value !== "" && value != null)
      .map(([name, value]) =>
        name === "upstream"
          ? [
              "upstream",
              {
                upstreamRef: value.upstream_ref,
                ahead: value.ahead,
                behind: value.behind,
                fetchedAtMs: value.fetched_at_ms ?? null,
                gone: value.gone === true,
              },
            ]
          : [camel(name), value],
      ),
  );
  return Object.keys(identity).length > 0 ? identity : undefined;
}

test("the fixture has cases", () => {
  assert.ok(fixture.cases.length > 0);
});

for (const fixtureCase of fixture.cases) {
  test(`bridge relays every report whole: ${fixtureCase.name}`, () => {
    for (const checkout of fixtureCase.checkouts) {
      for (const report of checkout.reports) {
        assert.deepEqual(projectIdentity(report), relayed(report));
      }
    }
  });
}

// C16: the bridge relays `upstream` whole or not at all, as every client decodes it.
for (const upstreamCase of fixture.upstream) {
  test(`bridge relays upstream as clients decode it: ${upstreamCase.name}`, () => {
    assert.deepEqual(
      upstreamStatus(upstreamCase.wire),
      upstreamCase.decoded ?? undefined,
    );
  });
}
