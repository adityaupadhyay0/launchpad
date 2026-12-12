# Orchestration

An orchestration is how your team works, as Launchpad runs it. Launchpad starts with its own,
the **Launchpad Method**, and it becomes yours as you change it. Nothing in it is fixed except
the record of what was decided, by whom and when.

## Layers

Settings resolve from the most specific layer that sets them:

1. **area** — a path prefix (`area:src/pay`); the longest match wins.
2. **team** — from `people.toml`; the team that owns the path.
3. **defaults** — everything else.

| Setting | Meaning | Method default |
|---|---|---|
| `workflow` | Which workflow agents follow here | `tdd` |
| `rigour` | `light`, `standard`, `strict` or `proof` | `standard` |
| `reviewers` | `owner`, `team`, or names | `owner` |
| `wip_limit` | Most agent changes open at once | `6` |
| `agents` | Whether agents may change code here | `true` |
| `conventions` | Check the confirmed house style | `true` |
| `intents` | Require a confirmed intent | `false` |
| `model_review_over_lines` | Model review only above this size (standard) | `200` |
| `auto_approve_usd` | Spend allowed without asking | `0` |

## Rigour

| Level | Checks |
|---|---|
| light | house style, build and tests |
| standard | + tests change with the code; model review above the line threshold |
| strict | + model review always; both teams review changes across a boundary |
| proof | + a proof or model check of the area's invariants |

Free checks run first and cost nothing. `launchpad orchestration estimate` shows the cost of the
rest before anything is spent.

## Commands

```
launchpad orchestration                     # what is in force
launchpad orchestration init [--from-history]
launchpad orchestration set area:src/pay rigour=proof
launchpad orchestration show --path src/pay/refund.rs
launchpad orchestration estimate [--base main]
launchpad orchestration record              # decisions, and whether the chain is intact

launchpad intent new "Refunds never exceed the charge" --area src/pay \
  --must "refund at most what was charged" --test tests/refund.rs
launchpad intent confirm IN-0001
launchpad intent check

launchpad orchestration set area:src/pay rigour=strict --replay 100   # what it would have done
launchpad orchestration guide [<card>] [--draft]
launchpad orchestration init --from one-shot-unattended
launchpad gate <id> [--approve-spend]

launchpad intent from-ticket PAY-12.md --area src/pay --test tests/refund.rs

launchpad studio                            # all of this, in the terminal
launchpad reviews [--from comments.json] [--rule 'println!']
launchpad conventions --replay 40
launchpad measures [--days 90] [--github]
```

## What the record does and does not prove

Each decision carries the hash of the one before it, so editing, removing, reordering or
inserting a past decision is detected. Removing the newest decisions leaves a shorter record
that still verifies; keep `.launchpad/decisions.jsonl` in git so its history shows that too.

## The gate

After an agent's change is verified, the orchestration decides what happens before a person
spends time on it, area by area: held if agents may not work there or a required intent is
missing; the house style checked on the added lines; model review where the rigour asks for
it, within the auto-approve limit or after someone approves the spend. Model review sees the
confirmed intents for the areas touched.

## The field guide

Cards other than the Launchpad Method are drafts built from public writing. They are not
checked with anyone at the companies named and imply no endorsement. Read them for ideas;
borrow a setting with `--draft` and `orchestration set`.
