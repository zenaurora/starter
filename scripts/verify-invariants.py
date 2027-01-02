# /// script
# dependencies = ["z3-solver==5.5.0.0"]
# ///
"""Run with uv run scripts/verify-invariants.py. No Starter process is started.

Each check asks for a counterexample to a small model, not a proof of Rust,
macOS or a library implementation. Keep the model paired with the tests in
docs/verification.md. A timeout, unknown or empty domain is a failure.
"""
from pathlib import Path
import re

from z3 import (
    And, BitVec, BitVecs, BitVecVal, Bool, Concat, Extract, If, Ints, LShR,
    Not, Or, Solver, UGE, UGT, ULE, sat, unsat,
)

SEARCH = (Path(__file__).resolve().parents[1] / "src/search.rs").read_text()


def constant(name):
    match = re.search(rf"\bconst {name}: \w+ = ([\d_]+);", SEARCH)
    if not match:
        raise ValueError(f"Missing search constant {name}")
    return int(match[1])


def check(name, domain, claim, *, example=False):
    solver = Solver()
    solver.set(timeout=10_000)
    solver.add(domain)
    if solver.check() != sat:
        raise ValueError(f"Invalid domain for {name}")
    solver.add(Not(claim))
    status = solver.check()
    if status == unsat and not example:
        print(f"PROVED   {name}")
    elif status == sat and example:
        print(f"WITNESS  {name}  {solver.model()}")
    else:
        detail = solver.model() if status == sat else solver.reason_unknown()
        raise AssertionError(f"{name} returned {status} {detail}")


def ranking():
    k, batch, limit = map(constant, ("RESULT_LIMIT", "RANK_BATCH", "FILE_LIMIT"))
    exact, prefix, cost, fuzzy, bonus, typo, penalty, edits, atom = map(constant, (
        "EXACT_SCORE", "PREFIX_SCORE", "MAX_PREFIX_COST", "FUZZY_SCORE",
        "MAX_FUZZY_BONUS", "TYPO_SCORE", "EDIT_PENALTY", "MAX_TYPOS", "MAX_FUZZY_ATOM",
    ))
    length, suffix, distance, points = Ints("length suffix distance bonus")
    check("exact > prefix > fuzzy > typo, no unsigned underflow",
          And(length >= 1, distance >= 0, distance <= edits, points >= 0, points <= bonus),
          And(exact > prefix, prefix - If(length > cost, cost, length) > fuzzy + points,
              fuzzy > typo, typo - penalty * distance >= 0))
    check("prefix length cost is monotone even at saturation",
          And(length >= 0, suffix >= 0),
          If(length > cost, cost, length) <= If(length + suffix > cost, cost, length + suffix))
    # Nucleo 0.3.1 default configuration. A matched character contributes
    # at most 16+10. Only the first boundary bonus can be doubled.
    check("short atom score fits u16 under Nucleo's bonus bound",
          And(length >= 1, length <= atom), length * 26 + 10 < 2**16)
    earlier, appended, extra = Ints("earlier appended extra_paths_in_runs")
    # The strict total key includes a tie-breaker. Each preceding run
    # contributes its first path plus zero or more duplicate titles.
    check("a run discarded at K cannot later reach the first K paths",
          And(earlier >= k, earlier < limit, appended >= 0, extra >= 0),
          And(0 < k < batch <= limit < 2**32, earlier + extra + appended >= k))
    check("old eager typo subtraction with 11 edits", distance == 11,
          typo - distance * penalty >= 0, example=True)


def masks():
    # Induction on the operands of an ASCII query, one arbitrary bit lane.
    # The empty prefix has zero missing characters and all real lanes set.
    misses, d, q, t = Ints("misses budget query_count title_count")
    present = Bool("present")
    step = Or(And(misses <= d, present), And(d > 0, misses <= d - 1))
    check("high-to-low mask update accepts exactly the allowed misses",
          And(misses >= 0, d >= 0, d <= constant("MAX_TYPOS")),
          step == (misses + If(present, 0, 1) <= d))
    # Once a title contains two occurrences, the table assumes it could
    # also contain every subsequent occurrence. Optimism is safe here.
    def deficit(n):
        return If(q > n, q - n, 0)
    check("two-level masks never overstate a symbol deficit",
          And(q >= 0, t >= 0), If(t >= 2, 0, deficit(t)) <= deficit(t))
    # An insertion can add one copy. A deletion removes one, a substitution
    # adds one and removes one, and a swap changes no counts.
    check("one insertion can repair at most one missing character",
          And(q >= 0, t >= 0), And(deficit(t + 1) <= deficit(t), deficit(t) - deficit(t + 1) <= 1))


def learning():
    # One bit per launch of *this* input, newest in bit zero. For a given
    # launch at most one application can receive the vote.
    votes, other = BitVecs("votes other", 8)
    chosen = Bool("chosen")
    updated = (votes << 1) | If(chosen, BitVecVal(1, 8), BitVecVal(0, 8))
    check("a launch keeps the last seven decisions and adds exactly the new choice",
          True, And(LShR(updated, 1) == (votes & 127), ((updated & 1) == 1) == chosen))

    def reverse(x):
        return Concat(*(Extract(i, i, x) for i in range(8)))
    # The recency tie-break is valid independently of the two frequencies.
    # Among all occupied slots the least significant bit is the newest.
    occupied = votes | other
    newest = occupied & -occupied
    check("recency tie-break prefers the most recent of two disjoint histories",
          And(votes != 0, other != 0, votes & other == 0),
          UGT(reverse(votes), reverse(other)) == ((votes & newest) != 0))
    check("direct comparison of one-vote histories picks yesterday's choice",
          And(votes == 1, other == 2), UGT(votes, other), example=True)


def lifecycle():
    old, now, age = BitVecs("old now age", 64)
    accepted = Bool("accepted")
    new = If(accepted, old + 1, old)
    check("catalog generation changes iff send succeeds, including wrap", True, (new != old) == accepted)
    check("old generation advanced on a rejected request", And(old == 0, Not(accepted)),
          ((old + 1) != old) == accepted, example=True)
    # Both ages are measured within one clock period.
    check("icon request order survives a counter wrap", ULE(age, old),
          ULE(now - (now - age), now - (now - old)))
    flags = BitVec("collection_behavior", 64)
    modern = Bool("all_apps_supported")
    def apply(f):
        base = f | 1 | (1 << 8)
        return If(modern, (base & ~(3 << 16)) | (1 << 18), base)
    touched = If(modern, BitVecVal(0x70101, 64), BitVecVal(0x101, 64))
    check("launcher window flags are idempotent and preserve unrelated bits", True,
          And(apply(apply(flags)) == apply(flags), (apply(flags) ^ flags) & ~touched == 0))
    pid = BitVec("pid", 32)
    check("a permitted PID stays positive after the signed cast",
          And(UGE(pid, 2), ULE(pid, 2**31 - 1)), pid > 1)
    check("old unsigned guard allowed a negative signed PID",
          And(UGE(pid, 2), pid == 2**31), pid > 1, example=True)


def accounting():
    maximum = 2**64 - 1
    a, b, c = Ints("received total third")
    valid = And(0 <= a, a <= maximum, 0 <= b, b <= maximum)
    def add(x, y):
        return If(x + y > maximum, maximum, x + y)
    check("saturating byte aggregation is independent of partition order",
          And(valid, 0 <= c, c <= maximum), add(add(a, b), c) == add(a, add(b, c)))
    # The quotient of non-negative integers is at most 100 if the
    # numerator is at most 100 times a positive denominator.
    numerator, denominator = If(a < b, a, b) * 100, If(b > 0, b, 1)
    check("progress numerator fits u128 and quotient is in [0,100]", valid,
          And(denominator > 0, numerator >= 0, numerator < 2**128, numerator <= denominator * 100))
    check("old u64 progress multiplication overflowed", And(valid, a == maximum // 100 + 1, b == 1),
          a * 100 <= maximum, example=True)


if __name__ == "__main__":
    ranking()
    masks()
    learning()
    lifecycle()
    accounting()
