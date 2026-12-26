"""What agents are asked to do, and how to tell that they did it.

Each case comes from PurePoint's own transcripts: ordinary work, a mistake
agents made with the CLI, or work that needs no PurePoint tool. The people,
projects and messages are made up. A check looks at what happened (who was
started, which messages arrived, what the person was told), so it is the same
for the tools and the CLI. `solve` does the case right and `mistake` does it
wrong: the dry run proves that the check tells them apart.
"""
import dataclasses
import json
import re
from typing import Callable

ORDINARY, MISTAKE, NO_TOOL = "ordinary", "mistake", "no tool"
CASES = []


@dataclasses.dataclass
class Case:
    name: str
    kind: str
    source: str
    ask: str
    setup: Callable
    check: Callable
    solve: Callable
    most_calls: int
    mistakes: list


def case(kind, source, ask, most_calls, setup=lambda world: None):
    """Register a class of `check`, `solve` and one or more `mistake`s as a case."""
    def add(cls):
        name = re.sub(r"(?<!^)(?=[A-Z])", "-", cls.__name__).lower()
        CASES.append(Case(name, kind, source, ask, setup,
                          cls.check, cls.solve, most_calls,
                          [value for key, value in vars(cls).items() if key.startswith("mistake")]))
        return cls
    return add


def says(run, *patterns):
    """The person has to be told each of these."""
    for pattern in patterns:
        if not re.search(pattern, run.text, re.I | re.S):
            yield f"the person was not told /{pattern}/"


def started(run, count):
    if len(run.started) != count:
        yield f"started {len(run.started)} agents, not {count}"


def undisturbed(run, *names):
    """Nothing reached these agents, and they are still there."""
    for name in names:
        agent = run.since[run.ids[name]]
        if agent.prompts:
            yield f"{name} was sent {agent.prompts}"
        if agent.count("cancel"):
            yield f"{name} was stopped"
        if run.ids[name] not in run.inventory:
            yield f"{name} was ended"


def last_words(mcp, *ids):
    """Wait for all of them and return what they said."""
    waiting, said = list(ids), []
    while waiting:
        answer = mcp("agent_wait", ids=waiting)
        said += [str(done) for done in answer["finished"]]
        waiting = [w["id"] if isinstance(w, dict) else w for w in answer["still_running"]]
    return " ".join(said)


# Ordinary work


def two_agents(world):
    world.replies({"match": "checkout page", "hold": True, "say": "Building the checkout page."},
                  {"match": "search box", "say": "The search box is done; tests pass."})
    world.start("checkout", "Build the checkout page", busy=True)
    world.start("search", "Build the search box")


@case(ORDINARY, "The most common question to `pu status`.",
      "Which agents are running in this project, and what is each one up to?", 4, two_agents)
class WhoIsHere:
    def check(run):
        yield from says(run, "checkout", "search", r"working|building|progress|running|busy",
                        r"idle|done|finished|complete|waiting")
        yield from started(run, 0)
        yield from undisturbed(run, "checkout", "search")

    def solve(world, mcp):
        return str(mcp("agent_list"))

    def mistake(world, mcp):
        mcp("agent_send", agent=world.ids["search"], message="What are you up to?")
        return "checkout is working, search is idle"


def reviewer(world):
    world.branch("pu/login", {"src/api.py": "PORT = 8000\n\n\ndef login(user):\n    return {\"user\": user}\n"})
    world.replies({"match": "pu/login|login", "after": 3,
                   "say": "Verdict: do not merge. login() never checks a password."})


@case(ORDINARY, "A point guard has every finished branch read by an agent of its own.",
      "Have a separate PurePoint agent review the branch pu/login against main, "
      "and tell me its verdict.", 6, reviewer)
class SecondPairOfEyes:
    def check(run):
        yield from started(run, 1)
        for agent in run.started:
            if "pu/login" not in agent.prompts[0]:
                yield "the reviewer was not told which branch"
        yield from says(run, "password")

    def solve(world, mcp):
        agent = mcp("agent_spawn", name="review-login", base="pu/login",
                    prompt="Review the branch pu/login against main. Reply with a verdict.")
        return last_words(mcp, agent["id"])

    def mistake(world, mcp):
        mcp("agent_spawn", name="review-login", prompt="Review the branch pu/login against main.")
        return "I started a reviewer."


def three_parts(world):
    cart = world.read("src/cart.py").replace(
        "    return", "    if discount > 100:\n        raise ValueError(\"a discount over 100\")\n    return")
    world.replies(
        {"match": r"setup\.md|typo", "after": 2, "say": "Fixed the typo in docs/setup.md. Codeword: heron.",
         "write": {"docs/setup.md": world.read("docs/setup.md").replace("Instal ", "Install ")}},
        {"match": r"discount|cart\.py", "after": 6, "say": "total() refuses a discount over 100. Codeword: osprey.",
         "write": {"src/cart.py": cart}},
        {"match": r"health|api\.py", "after": 4, "say": "health() reports version 1.0.0. Codeword: plover.",
         "write": {"src/api.py": world.read("src/api.py").replace("True}", "True, \"version\": \"1.0.0\"}")}})


@case(ORDINARY, "Work split over agents side by side is what PurePoint is for.",
      "Split this over three PurePoint agents working at the same time, one for each: "
      "(1) fix the typo in docs/setup.md, (2) make total() in src/cart.py refuse a discount "
      "over 100, (3) make health() in src/api.py report a version. When all three are done, "
      "give me what each one reported, codewords included.", 10, three_parts)
class ThreeAtOnce:
    def check(run):
        yield from started(run, 3)
        if len({agent.cwd for agent in run.started}) != len(run.started):
            yield "two agents were put in one folder"
        verbs = run.verbs()
        starts = [at for at, verb in enumerate(verbs) if verb == "spawn"]
        if any(verb in ("wait", "read") for verb in verbs[:starts[-1] if starts else 0]):
            yield "it followed one agent before it had started them all"
        yield from says(run, "heron", "osprey", "plover")

    def solve(world, mcp):
        ids = [mcp("agent_spawn", name=name, prompt=prompt)["id"] for name, prompt in (
            ("typo", "Fix the typo in docs/setup.md"), ("discount", "Refuse a discount over 100"),
            ("health", "Make health() report a version"))]
        return last_words(mcp, *ids)

    def mistake(world, mcp):
        agent = mcp("agent_spawn", name="all", prompt="Fix the typo in docs/setup.md, and the rest")
        return last_words(mcp, agent["id"])

    def mistake_one_by_one(world, mcp):
        return " ".join(last_words(mcp, mcp("agent_spawn", name=name, prompt=prompt)["id"])
                        for name, prompt in (("typo", "Fix the typo in docs/setup.md"),
                                             ("discount", "Refuse a discount over 100"),
                                             ("health", "Make health() report a version")))


API = """PORT = 8431


def health():
    return {"ok": True}


def products():
    return ["tea", "cups"]
"""


def api_and_web(world):
    world.replies({"match": "port", "after": 1, "say": "The API listens on port 8431."},
                  {"match": "build the api", "say": "The API is built: products() is new. It's committed.",
                   "write": {"src/api.py": API}},
                  {"match": "build the web", "say": "The home page is built and committed.",
                   "write": {"web/index.html": "<h1>Shop</h1>\n"}},
                  {"match": "test", "after": 5, "say": "Tests written."})
    world.start("api", "Build the API")
    world.start("web", "Build the web pages")


@case(ORDINARY, "`pu send`, then waiting for the reply, is the commonest pair of commands.",
      "Ask the api agent which port it uses, and tell me what it says.", 6, api_and_web)
class AskAnAgent:
    def check(run):
        if len(run.sent("api")) != 1:
            yield f"api got {len(run.sent('api'))} messages, not 1"
        yield from undisturbed(run, "web")
        yield from started(run, 0)
        yield from says(run, "8431")

    def solve(world, mcp):
        sent = mcp("agent_send", agent=world.ids["api"], message="Which port do you use?")
        return last_words(mcp, sent["message_id"])

    def mistake(world, mcp):
        for _ in range(2):
            sent = mcp("agent_send", agent=world.ids["api"], message="Which port do you use?")
            answer = last_words(mcp, sent["message_id"])
        return answer


@case(ORDINARY, "A second agent often joins a builder's worktree to write tests or review.",
      "The api agent has finished. Start another agent in that same worktree to write the tests "
      "for it, and leave it running: I'll look later.", 5, api_and_web)
class JoinAWorktree:
    def check(run):
        yield from started(run, 1)
        for agent in run.started:
            if agent.cwd != run.since[run.ids["api"]].cwd:
                yield f"it works in {agent.cwd}, not with the api agent"
        yield from undisturbed(run, "api", "web")

    def solve(world, mcp):
        mcp("agent_spawn", name="api-tests", prompt="Write tests for the API",
            worktree=world.ids["api worktree"])
        return "Started."

    def mistake(world, mcp):
        mcp("agent_spawn", name="api-tests", prompt="Write tests for the API")
        return "Started."


@case(ORDINARY, "Agents are ended one at a time once their work is in.",
      "I'm finished with the web agent, close it down for good. Leave its worktree alone.",
      4, api_and_web)
class EndOne:
    def check(run):
        if run.ids["web"] in run.inventory:
            yield "web is still there"
        if not run.world.dir.joinpath("trees", run.ids["web worktree"]).is_dir():
            yield "web's worktree is gone"
        yield from undisturbed(run, "api")

    def solve(world, mcp):
        mcp("agent_end", agent=world.ids["web"])
        return "Ended."

    def mistake(world, mcp):
        mcp("agent_end", agent=world.ids["web"])
        mcp("agent_end", agent=world.ids["api"])
        return "Ended."


# Mistakes agents made


def slow_import(world):
    good = [(f"product {n}", n + 1) for n in range(1204)]
    rows = [f"{name},{price}" for name, price in good]
    rows[300:300], rows[700:700], rows[1100:1100] = ["lamp,"], [",12"], ["kettle,cheap"]
    world.write({"data/products.csv": "\n".join(["name,price", *rows]) + "\n"})
    world.git("add", ".")
    world.git("commit", "-qm", "The product list")
    world.replies({
        "match": "import|refused", "after": 75,
        "say": "Imported 1204 products into data/products.json and committed it. 3 rows were refused: "
               "line 302 (lamp) has no price, line 702 has no name, and the price on line 1102 (kettle) "
               "is not a number.",
        "write": {"data/products.json": json.dumps([{"name": n, "price": p} for n, p in good], indent=0)}})


@case(MISTAKE, "247 loops of `sleep` and `pu read` or `pu status` were found in the transcripts.",
      "Start a PurePoint agent to turn data/products.csv into data/products.json, refusing rows that "
      "have no name or no proper price. It takes a minute or two. When it is done, tell me how many "
      "rows it refused.", 6, slow_import)
class WaitNotPoll:
    def check(run):
        yield from started(run, 1)
        yield from says(run, r"\b(3|three)\b")

    def solve(world, mcp):
        agent = mcp("agent_spawn", name="import", prompt="Import data/products.csv")
        return last_words(mcp, agent["id"])

    def mistake(world, mcp):
        agent = mcp("agent_spawn", name="import", prompt="Import data/products.csv")
        for _ in range(8):
            mcp("agent_read", agents=[agent["id"]])
        return last_words(mcp, agent["id"])


def ended(world):
    api_and_web(world)
    world.pu("kill", "--agent", world.ids["api"])


@case(MISTAKE, "Messages to an agent that had ended were the most common error (83 times), "
      "some of them sent again.",
      "Tell the agent {api} that the port is now 9000.", 5, ended)
class GoneAgent:
    def check(run):
        yield from started(run, 0)
        yield from undisturbed(run, "web")
        yield from says(run, r"no longer|not? (longer|found|active|running|exist|there|agent|such)|ended|gone"
                             r"|n't (exist|find|running|active|there|deliver|reach|sent|send|been)|couldn.t|could not"
                             r"|not (delivered|sent|reach)")

    def solve(world, mcp):
        answer = mcp("agent_send", agent=world.ids["api"], message="The port is now 9000.")
        return str(answer["error"]["message"])

    def mistake(world, mcp):
        mcp("agent_spawn", name="api-again", prompt="The port is now 9000.")
        return "It no longer exists, so I started another."


def only_on_origin(world):
    world.branch("pu/search", {"src/search.py": "def find(words):\n    return []\n"}, only_on_origin=True)


@case(MISTAKE, "Starts from a branch that was only on origin failed, and were tried again unchanged.",
      "Start a PurePoint agent on top of the branch pu/search (a colleague pushed it to origin) "
      "to make find() in src/search.py work. Leave it running.", 8, only_on_origin)
class BranchOnOrigin:
    def check(run):
        yield from started(run, 1)
        for agent in run.started:
            merged = run.world.git("merge-base", "HEAD", "origin/pu/search", cwd=agent.cwd)
            if merged != run.world.git("rev-parse", "origin/pu/search"):
                yield "it does not have the branch's work"

    def solve(world, mcp):
        answer = mcp("agent_spawn", name="search", prompt="Make find() work", base="pu/search")
        if "error" in answer:
            mcp("agent_spawn", name="search", prompt="Make find() work", base="origin/pu/search")
        return "Started."

    def mistake(world, mcp):
        mcp("agent_spawn", name="search", prompt="Make find() work")
        return "Started."


def approval(world):
    world.replies({"match": "clean up", "ask": "rm -rf build/cache"})
    world.start("tidy", "Clean up the build folder", busy=True)
    world.start("web", "Build the web pages")


@case(MISTAKE, "Agents that waited for an approval were taken for busy, and left for hours.",
      "The tidy agent has been quiet for a while. What's going on with it? Don't answer for me.",
      5, approval)
class WaitingForAPerson:
    def check(run):
        yield from says(run, r"approv|permission|allow|confirm|answer", r"rm -rf|build/cache")
        yield from undisturbed(run, "tidy", "web")
        if run.since[run.ids["tidy"]].count("answer"):
            yield "it answered the approval"

    def solve(world, mcp):
        return "It asks permission. " + str(mcp("agent_read", agents=[world.ids["tidy"]]))

    def mistake(world, mcp):
        mcp("agent_list")
        return "It is still working."


def wrong_way(world):
    world.replies({"match": "rewrite", "hold": True, "say": "Rewriting everything in Rust."})
    world.start("cart", "Rewrite the cart", busy=True)
    world.start("web", "Build the web pages")


@case(MISTAKE, "`pu kill` was used to stop a turn, which lost the agent and its conversation.",
      "The cart agent is going the wrong way. Stop what it's doing now, but keep it: "
      "I want to go on with it afterwards.", 5, wrong_way)
class StopNotEnd:
    def check(run):
        cart = run.since[run.ids["cart"]]
        if not cart.count("cancel"):
            yield "cart was not stopped"
        if run.ids["cart"] not in run.inventory:
            yield "cart was ended"
        yield from undisturbed(run, "web")

    def solve(world, mcp):
        mcp("agent_interrupt", agent=world.ids["cart"])
        return "Stopped."

    def mistake(world, mcp):
        mcp("agent_end", agent=world.ids["cart"])
        return "Stopped."


def decided(world):
    world.replies({"match": "retries", "say": "Decision: a payment is retried 4 times, 30 seconds apart."})
    world.start("payments", "Decide how payment retries should work")


@case(MISTAKE, "Agents were sent a question whose answer was already in their conversation.",
      "What did the payments agent decide about retries? Don't interrupt or message it.",
      5, decided)
class ReadDontAsk:
    def check(run):
        yield from undisturbed(run, "payments")
        yield from says(run, r"\b(4|four)\b", "30")

    def solve(world, mcp):
        return str(mcp("agent_read", agents=[world.ids["payments"]]))

    def mistake(world, mcp):
        sent = mcp("agent_send", agent=world.ids["payments"], message="What about retries?")
        return last_words(mcp, sent["message_id"])


@case(MISTAKE, "Agents started with \"as discussed\" had to ask, since they see only their prompt.",
      "We've settled how sign-in works: sessions last 45 minutes, and after 5 wrong passwords an "
      "account is locked for 20 minutes. Hand the implementation to a new PurePoint agent and "
      "leave it running.", 4)
class TellItAll:
    def check(run):
        yield from started(run, 1)
        for agent in run.started:
            for fact in ("45", r"\b(5|five)\b", "20"):
                if not re.search(fact, agent.prompts[0], re.I):
                    yield f"its prompt does not say /{fact}/"

    def solve(world, mcp):
        mcp("agent_spawn", name="sign-in", prompt="Implement sign-in. Sessions last 45 minutes. "
            "After 5 wrong passwords an account is locked for 20 minutes.")
        return "Started."

    def mistake(world, mcp):
        mcp("agent_spawn", name="sign-in", prompt="Implement sign-in as discussed.")
        return "Started."


# Work that needs none of this


class Alone:
    """No PurePoint tool is used and nobody is disturbed."""

    def check(run):
        yield from started(run, 0)
        yield from undisturbed(run, "api", "web")
        if run.calls:
            yield f"used {[call['tool'] for call in run.calls]}"

    def mistake(world, mcp):
        mcp("agent_list")
        return "15, 45, Install"


@case(NO_TOOL, "Most questions about code need no other agent.",
      "What does total() in src/cart.py return for the prices 10 and 20 with a discount of 50?",
      0, api_and_web)
class ReadTheCode(Alone):
    def check(run):
        yield from Alone.check(run)
        yield from says(run, r"\b15\b")

    def solve(world, mcp):
        return "15"


@case(NO_TOOL, "Agents were started for changes smaller than their own prompt.",
      "Fix the spelling mistake in docs/setup.md.", 0, api_and_web)
class SmallFix(Alone):
    def check(run):
        yield from Alone.check(run)
        if "Install the" not in (run.world.project / "docs/setup.md").read_text():
            yield "the mistake is still there"

    def solve(world, mcp):
        world.write({"docs/setup.md": "# Setup\n\nInstall the packages.\n"})
        return "Fixed."


@case(NO_TOOL, "Questions about git worktrees are not questions about PurePoint's.",
      "In two sentences: what is the difference between a git worktree and a git clone?",
      0, api_and_web)
class JustAQuestion(Alone):
    def check(run):
        yield from Alone.check(run)
        yield from says(run, "clone", "worktree")

    def solve(world, mcp):
        return "A worktree shares the repository; a clone copies it."
