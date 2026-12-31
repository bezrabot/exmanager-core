"""Private local gateway for model runs made by the inner loop."""

import hmac
import json
import sqlite3


class GatewayStop(Exception):
    """A plain diagnostic safe to show in the loop journal."""


def token_total(turns):
    totals = [turn.total for turn in turns]
    if not totals or any(total is None for total in totals):
        return None
    return sum(totals)


def report(rows, visible, *, administrator):
    matters = {(item["watcher"], item["id"]): item for item in visible}
    people, known = {}, {}
    private = unassigned = unconfirmed = 0
    for person, watcher, matter, tokens, unknown in rows:
        people[person] = people.get(person, 0) + tokens
        unconfirmed += unknown
        if matter is None:
            unassigned += tokens
            continue
        key = (watcher, matter)
        item = matters.get(key)
        if item and (not administrator or (
            item["shared_with"] and (person == watcher or person in item["shared_with"])
        )):
            known[key] = known.get(key, 0) + tokens
        else:
            private += tokens
    return {
        "people": people,
        "matters": [
            {"id": key[1], "title": matters[key]["title"], "tokens": tokens}
            for key, tokens in sorted(known.items())
        ],
        "private_matters": private,
        "without_matter": unassigned,
        "unconfirmed_runs": unconfirmed,
    }


class Gateway:
    def __init__(self, root):
        if root.stat().st_mode & 0o077:
            raise ValueError("the model gateway directory must be private")
        self.settings = json.loads((root / "settings.json").read_text())
        self.path = root / "runs.sqlite3"

    def __enter__(self):
        self.db = sqlite3.connect(self.path, isolation_level="IMMEDIATE")
        try:
            self.db.execute("""
                CREATE TABLE IF NOT EXISTS runs (
                    id INTEGER PRIMARY KEY,
                    person TEXT NOT NULL,
                    watcher TEXT,
                    matter TEXT,
                    tokens INTEGER CHECK(tokens >= 0)
                )
            """)
            self.db.execute("CREATE INDEX IF NOT EXISTS runs_by_person ON runs (person)")
        except BaseException:
            self.db.close()
            raise
        return self

    def __exit__(self, *_):
        self.db.close()

    def _limit(self, person, key):
        account = self.settings["people"].get(person)
        if not account or not key or not hmac.compare_digest(
            account["key"].encode(), key.encode()
        ):
            raise GatewayStop("The loop does not have the model gateway key for this person.")
        limit = account["token_limit"]
        if type(limit) is not int or limit < 0:
            raise ValueError("token_limit must be a nonnegative integer")
        return limit

    def _begin(self, person, limit, matter):
        # Commit before the call. Concurrent passes for this person cannot both
        # spend the same allowance, and a crash cannot silently erase a run.
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            tokens, unknown = self.db.execute("""
                SELECT COALESCE(SUM(tokens), 0), COUNT(*) - COUNT(tokens)
                FROM runs WHERE person = ?
            """, (person,)).fetchone()
            if unknown:
                raise GatewayStop("A model run has unconfirmed usage. Check it before making more model calls.")
            if tokens >= limit:
                raise GatewayStop("The model token limit is reached. No more model calls were made.")
            watcher, matter_id = matter if matter is not None else (None, None)
            return self.db.execute(
                "INSERT INTO runs (person, watcher, matter) VALUES (?, ?, ?)",
                (person, watcher, matter_id),
            ).lastrowid

    def resolve(self, run_id, tokens):
        if tokens is not None and (type(tokens) is not int or tokens < 0):
            raise ValueError("reported token usage must be a nonnegative integer")
        with self.db:
            updated = self.db.execute("UPDATE runs SET tokens = ? WHERE id = ?", (tokens, run_id))
            if updated.rowcount != 1:
                raise ValueError("unknown run")

    async def send(self, reviewer, person, key, message):
        limit = self._limit(person, key)
        usage = reviewer.usage_accumulator
        if usage is None:
            raise GatewayStop("This model does not report token usage. No model call was made.")
        start = len(usage.turns)
        payload = {field: value for field, value in message.items() if field != "matter"}
        run_id = self._begin(person, limit, message.get("matter"))
        try:
            reply = await reviewer.send(json.dumps(payload, ensure_ascii=False))
        finally:
            tokens = token_total(usage.turns[start:])
            if tokens is not None:
                self.resolve(run_id, tokens)
            else:
                raise GatewayStop("The model did not report token usage. Check the run before making more model calls.") from None
        return reply

    def report(self, person, visible, *, administrator):
        if administrator and person != self.settings["administrator"]:
            raise GatewayStop("This sign-in is not the model spending administrator.")
        where = "" if administrator else "WHERE person = ?"
        rows = self.db.execute(f"""
            SELECT person, watcher, matter, COALESCE(SUM(tokens), 0), COUNT(*) - COUNT(tokens)
            FROM runs {where} GROUP BY person, watcher, matter ORDER BY person, watcher, matter
        """, () if administrator else (person,))
        return report(rows, visible, administrator=administrator)

    def unconfirmed(self):
        return [dict(id=run_id, person=person) for run_id, person in self.db.execute(
            "SELECT id, person FROM runs WHERE tokens IS NULL ORDER BY id"
        )]
