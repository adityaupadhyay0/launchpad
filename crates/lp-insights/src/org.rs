//! A model of the organisation, read from git and corrected by people, that tests itself.
//!
//! - **Structure:** teams, the areas each is responsible for, and who works where. Declared
//!   ownership (`people.toml`) wins over what history suggests; where they disagree, that is
//!   itself worth knowing.
//! - **Coordination:** when two areas change together, the people working on them need to
//!   coordinate (Cataldo and Herbsleb's coordination requirements). From git alone, two people
//!   are taken to coordinate when they have worked on the same files. Coupled teams whose people
//!   rarely meet in the code are **barriers**; people who work on both sides are **bridges**;
//!   areas only one person knows are **islands**.
//! - **Tests:** every claim carries a prediction, checked on the most recent third of history,
//!   which the model was not built from.
//!
//! One person working alone has no responsibility structure, so a solo repository gets the
//! map of its own code (what changes together) and nothing about teams.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One change, as the organisation model sees it.
pub(crate) struct OrgChange<'a> {
    pub time: i64,
    pub author: &'a str,
    pub sha: &'a str,
    /// Areas of the source files it touched (no tests or docs).
    pub areas: BTreeSet<String>,
    pub files: Vec<&'a str>,
    pub followed_by_fix: bool,
}

/// `solo`, `team`, or `organisation`.
fn mode_for(active: usize, teams: usize) -> &'static str {
    if active <= 2 {
        "solo"
    } else if teams <= 2 && active <= 15 {
        "team"
    } else {
        "organisation"
    }
}

/// A team and what it is responsible for.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrgTeam {
    pub name: String,
    pub areas: Vec<String>,
    /// People who mostly work here (anonymous labels unless names are allowed), at most eight.
    pub members: Vec<String>,
    /// How many people mostly work here.
    pub people: usize,
    /// Changes in its areas over the window.
    pub changes: usize,
    /// `declared` (people.toml) or `inferred` (history).
    pub source: String,
}

/// Two areas that change together.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Coupling {
    pub a: String,
    pub b: String,
    /// Changes that touched both.
    pub together: usize,
    /// `together` over the smaller area's changes.
    pub strength: f64,
}

/// Coordination between two teams, as the code demands it and as it happens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Boundary {
    pub a: String,
    pub b: String,
    /// Pairs of people, one on each side, whose work needs coordinating.
    pub needed_pairs: usize,
    /// Of those, pairs who have worked on the same files.
    pub met_pairs: usize,
    /// `met_pairs / needed_pairs`.
    pub congruence: f64,
    /// People with real work on both sides.
    pub bridges: Vec<String>,
    /// Changes that touched both teams' areas.
    pub crossing_changes: usize,
    /// True when the code couples the teams but their people rarely meet in it: under 30% of
    /// the pairs who need to coordinate have, at most one bridge, and at least eight such pairs.
    pub barrier: bool,
    /// Short hashes of changes that crossed it (up to 8).
    pub evidence: Vec<String>,
}

/// An area only one person really knows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Island {
    pub area: String,
    pub person: String,
    pub share: f64,
    pub changes: usize,
}

/// Who to ask about an area: the people who worked there most recently and most.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AskAbout {
    pub area: String,
    pub people: Vec<String>,
}

/// A prediction the model makes, and how it fared on history it was not built from.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claim {
    pub prediction: String,
    /// `held`, `did not hold`, or `not enough data`.
    pub verdict: String,
    pub detail: String,
}

/// The model of the organisation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrgModel {
    /// `solo`, `team`, or `organisation`.
    pub mode: String,
    /// One sentence a person reads first.
    pub sentence: String,
    /// People with at least three changes in the window.
    pub active_people: usize,
    pub teams: Vec<OrgTeam>,
    pub couplings: Vec<Coupling>,
    pub boundaries: Vec<Boundary>,
    pub islands: Vec<Island>,
    pub ask: Vec<AskAbout>,
    /// Share of needed coordination that happens, across all team boundaries.
    pub congruence: Option<f64>,
    pub claims: Vec<Claim>,
    /// True when the team structure comes from `people.toml`.
    pub declared: bool,
}

/// Inputs beyond the changes themselves.
pub(crate) struct OrgContext<'a> {
    /// Declared teams: (name, path prefixes owned).
    pub declared: &'a [(String, Vec<String>)],
    /// Newest time in the window, for recency.
    pub newest: i64,
}

fn team_of_area(area: &str, declared: &[(String, Vec<String>)]) -> Option<String> {
    let mut best: Option<(usize, &str)> = None;
    for (team, owns) in declared {
        for p in owns {
            let p = p.trim_end_matches('/');
            if (area == p
                || area.starts_with(&format!("{p}/"))
                || p.starts_with(&format!("{area}/")))
                && best.is_none_or(|(l, _)| p.len() > l)
            {
                best = Some((p.len(), team));
            }
        }
    }
    best.map(|(_, t)| t.to_string())
}

/// Group people who work on the same areas (cosine similarity of their work across areas,
/// weighted towards areas few people touch, merged greedily while groups stay at least 0.65
/// alike), then give each area to the group that
/// does the largest share of its work, when that share is at least 40%. Returns area → team.
fn infer_teams(
    changes: &[OrgChange<'_>],
    active: &[(&str, usize)],
    areas: &BTreeSet<String>,
) -> Vec<(String, String)> {
    let people: Vec<&str> = active.iter().take(150).map(|(p, _)| *p).collect();
    let index: HashMap<&str, usize> = people.iter().enumerate().map(|(i, p)| (*p, i)).collect();
    let area_ix: BTreeMap<&str, usize> = areas
        .iter()
        .enumerate()
        .map(|(i, a)| (a.as_str(), i))
        .collect();
    let mut work = vec![vec![0.0f64; areas.len()]; people.len()];
    let mut area_work: Vec<BTreeMap<usize, usize>> = vec![BTreeMap::new(); areas.len()];
    for c in changes {
        let Some(&pi) = index.get(c.author) else {
            continue;
        };
        for a in &c.areas {
            if let Some(&ai) = area_ix.get(a.as_str()) {
                work[pi][ai] += 1.0;
                *area_work[ai].entry(pi).or_default() += 1;
            }
        }
    }
    // Weight each area by how few people work in it, so shared ground (an area everyone
    // touches) does not make everyone look alike, and normalise each person's work.
    let n_people = people.len().max(1) as f64;
    for ai in 0..areas.len() {
        let in_area = work.iter().filter(|w| w[ai] > 0.0).count().max(1) as f64;
        let idf = (n_people / in_area).ln().max(0.0) + 0.05;
        for w in work.iter_mut() {
            w[ai] = (1.0 + w[ai]).ln() * idf * f64::from(u8::from(w[ai] > 0.0));
        }
    }
    for w in work.iter_mut() {
        let norm = w.iter().map(|x| x * x).sum::<f64>().sqrt();
        if norm > 0.0 {
            w.iter_mut().for_each(|x| *x /= norm);
        }
    }
    let cos = |x: &[f64], y: &[f64]| {
        let (mut d, mut nx, mut ny) = (0.0, 0.0, 0.0);
        for (a, b) in x.iter().zip(y) {
            d += a * b;
            nx += a * a;
            ny += b * b;
        }
        if nx == 0.0 || ny == 0.0 {
            0.0
        } else {
            d / (nx.sqrt() * ny.sqrt())
        }
    };
    // Each group: (members, summed work vector).
    let mut groups: Vec<(Vec<usize>, Vec<f64>)> = (0..people.len())
        .map(|i| (vec![i], work[i].clone()))
        .collect();
    loop {
        let mut best: Option<(f64, usize, usize)> = None;
        for i in 0..groups.len() {
            for j in (i + 1)..groups.len() {
                let s = cos(&groups[i].1, &groups[j].1);
                if s >= 0.65 && best.is_none_or(|(b, _, _)| s > b) {
                    best = Some((s, i, j));
                }
            }
        }
        let Some((_, i, j)) = best else { break };
        let (mj, vj) = groups.remove(j);
        groups[i].0.extend(mj);
        for (a, b) in groups[i].1.iter_mut().zip(vj) {
            *a += b;
        }
    }
    let group_of: HashMap<usize, usize> = groups
        .iter()
        .enumerate()
        .flat_map(|(g, (m, _))| m.iter().map(move |p| (*p, g)))
        .collect();
    // Area → group by share of work; name each group by its largest areas.
    let names: Vec<&str> = areas.iter().map(String::as_str).collect();
    let mut owned: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
    for (ai, by) in area_work.iter().enumerate() {
        let total: usize = by.values().sum();
        let mut per_group: BTreeMap<usize, usize> = BTreeMap::new();
        for (p, n) in by {
            if let Some(g) = group_of.get(p) {
                *per_group.entry(*g).or_default() += n;
            }
        }
        if let Some((g, n)) = per_group.iter().max_by_key(|(_, n)| **n) {
            if *n * 10 >= total * 4 && total > 0 {
                owned.entry(*g).or_default().push((ai, *n));
            }
        }
    }
    let mut out = Vec::new();
    for (_, mut list) in owned {
        list.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let name = list
            .iter()
            .take(2)
            .map(|(ai, _)| names[*ai])
            .collect::<Vec<_>>()
            .join(" + ");
        for (ai, _) in &list {
            out.push((names[*ai].to_string(), name.clone()));
        }
    }
    out
}

/// Build the model. `label` turns an author into what may be shown.
pub(crate) fn model(
    changes: &[OrgChange<'_>],
    ctx: &OrgContext<'_>,
    label: &mut dyn FnMut(&str) -> String,
) -> OrgModel {
    // People and their work.
    let mut per_person: BTreeMap<&str, usize> = BTreeMap::new();
    for c in changes {
        *per_person.entry(c.author).or_default() += 1;
    }
    let mut active: Vec<(&str, usize)> = per_person
        .iter()
        .filter(|(_, n)| **n >= 3)
        .map(|(p, n)| (*p, *n))
        .collect();
    active.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    active.truncate(300);
    let active_set: BTreeSet<&str> = active.iter().map(|(p, _)| *p).collect();

    // Area → team: declared ownership wins; otherwise teams are groups of people who work on
    // the same areas, and a team is responsible for the areas where it does most of the work.
    let declared = !ctx.declared.is_empty();
    let mut area_team: BTreeMap<String, String> = BTreeMap::new();
    let all_areas: BTreeSet<String> = changes.iter().flat_map(|c| c.areas.clone()).collect();
    if declared {
        for a in &all_areas {
            if let Some(t) = team_of_area(a, ctx.declared) {
                area_team.insert(a.clone(), t);
            }
        }
    } else {
        for (a, t) in infer_teams(changes, &active, &all_areas) {
            area_team.insert(a, t);
        }
    }

    // Area statistics: changes, people, recency-weighted people.
    let mut area_changes: BTreeMap<&str, usize> = BTreeMap::new();
    let mut area_people: BTreeMap<&str, BTreeMap<&str, f64>> = BTreeMap::new();
    let mut area_counts: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    let mut pair_together: BTreeMap<(String, String), usize> = BTreeMap::new();
    for c in changes {
        let age_days = ((ctx.newest - c.time).max(0) as f64) / 86_400.0;
        let w = 0.5f64.powf(age_days / 90.0);
        for a in &c.areas {
            *area_changes.entry(a.as_str()).or_default() += 1;
            *area_people
                .entry(a.as_str())
                .or_default()
                .entry(c.author)
                .or_default() += w;
            *area_counts
                .entry(a.as_str())
                .or_default()
                .entry(c.author)
                .or_default() += 1;
        }
        let v: Vec<&String> = c.areas.iter().collect();
        for i in 0..v.len() {
            for j in (i + 1)..v.len() {
                *pair_together
                    .entry((v[i].clone(), v[j].clone()))
                    .or_default() += 1;
            }
        }
    }

    // Couplings.
    let min_together = (changes.len() / 100).max(3);
    let mut couplings: Vec<Coupling> = pair_together
        .iter()
        .filter_map(|((a, b), n)| {
            let small = area_changes
                .get(a.as_str())
                .copied()
                .unwrap_or(0)
                .min(area_changes.get(b.as_str()).copied().unwrap_or(0));
            let strength = if small == 0 {
                0.0
            } else {
                *n as f64 / small as f64
            };
            (*n >= min_together && strength >= 0.1).then(|| Coupling {
                a: a.clone(),
                b: b.clone(),
                together: *n,
                strength,
            })
        })
        .collect();
    couplings.sort_by_key(|c| std::cmp::Reverse(c.together));
    couplings.truncate(24);

    // People: home team (where most of their work is), areas and files.
    let mut person_team_work: HashMap<&str, BTreeMap<String, usize>> = HashMap::new();
    let mut person_areas: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let mut person_files: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for c in changes.iter().filter(|c| active_set.contains(c.author)) {
        for a in &c.areas {
            person_areas.entry(c.author).or_default().insert(a.as_str());
            if let Some(t) = area_team.get(a) {
                *person_team_work
                    .entry(c.author)
                    .or_default()
                    .entry(t.clone())
                    .or_default() += 1;
            }
        }
        for f in &c.files {
            person_files.entry(c.author).or_default().insert(f);
        }
    }

    // Teams.
    let mut team_names: Vec<String> = area_team.values().cloned().collect();
    team_names.sort();
    team_names.dedup();
    let mut teams: Vec<OrgTeam> = team_names
        .iter()
        .map(|t| {
            let areas: Vec<String> = area_team
                .iter()
                .filter(|(_, tt)| *tt == t)
                .map(|(a, _)| a.clone())
                .collect();
            let changes_t: usize = areas
                .iter()
                .map(|a| area_changes.get(a.as_str()).copied().unwrap_or(0))
                .sum();
            let mut members: Vec<(&str, usize)> = active
                .iter()
                .filter_map(|(p, _)| {
                    let w = person_team_work.get(p)?;
                    let total: usize = w.values().sum();
                    let here = w.get(t).copied().unwrap_or(0);
                    (here * 2 >= total.max(1)).then_some((*p, here))
                })
                .collect();
            members.sort_by_key(|m| std::cmp::Reverse(m.1));
            OrgTeam {
                name: t.clone(),
                areas,
                people: members.len(),
                members: members.iter().take(8).map(|(p, _)| label(p)).collect(),
                changes: changes_t,
                source: if declared { "declared" } else { "inferred" }.into(),
            }
        })
        .collect();
    teams.sort_by_key(|t| std::cmp::Reverse(t.changes));
    if !declared {
        teams.retain(|t| !t.members.is_empty());
    }

    // Boundaries between teams: needed versus met coordination.
    let coupled_areas: BTreeSet<(String, String)> = couplings
        .iter()
        .map(|c| (c.a.clone(), c.b.clone()))
        .collect();
    let home = |p: &str| -> Option<String> {
        person_team_work
            .get(p)
            .and_then(|w| w.iter().max_by_key(|(_, n)| **n).map(|(t, _)| t.clone()))
    };
    let mut boundary: BTreeMap<(String, String), (usize, usize, BTreeSet<&str>)> = BTreeMap::new();
    let people: Vec<&str> = active.iter().map(|(p, _)| *p).collect();
    let homes: Vec<Option<String>> = people.iter().map(|p| home(p)).collect();
    for i in 0..people.len() {
        for j in (i + 1)..people.len() {
            let (Some(ti), Some(tj)) = (&homes[i], &homes[j]) else {
                continue;
            };
            if ti == tj {
                continue;
            }
            let (ai, aj) = (&person_areas[people[i]], &person_areas[people[j]]);
            let needed = ai.iter().any(|a| {
                aj.iter().any(|b| {
                    a != b
                        && (coupled_areas.contains(&(a.to_string(), b.to_string()))
                            || coupled_areas.contains(&(b.to_string(), a.to_string())))
                })
            });
            if !needed {
                continue;
            }
            let met = person_files
                .get(people[i])
                .zip(person_files.get(people[j]))
                .is_some_and(|(fi, fj)| fi.intersection(fj).next().is_some());
            let key = if ti < tj {
                (ti.clone(), tj.clone())
            } else {
                (tj.clone(), ti.clone())
            };
            let e = boundary.entry(key).or_default();
            e.0 += 1;
            e.1 += usize::from(met);
        }
    }
    // Bridges: real work (at least 3 changes) on both sides.
    for p in &people {
        if let Some(w) = person_team_work.get(p) {
            let sides: Vec<&String> = w.iter().filter(|(_, n)| **n >= 3).map(|(t, _)| t).collect();
            for x in 0..sides.len() {
                for y in (x + 1)..sides.len() {
                    let key = (sides[x].clone(), sides[y].clone());
                    if let Some(e) = boundary.get_mut(&key) {
                        e.2.insert(p);
                    }
                }
            }
        }
    }
    let crosses = |c: &OrgChange<'_>, a: &str, b: &str| {
        let ts: BTreeSet<&String> = c.areas.iter().filter_map(|x| area_team.get(x)).collect();
        ts.iter().any(|t| t.as_str() == a) && ts.iter().any(|t| t.as_str() == b)
    };
    let mut boundaries: Vec<Boundary> = boundary
        .into_iter()
        .filter(|(_, (needed, _, _))| *needed >= 3)
        .map(|((a, b), (needed, met, br))| {
            let crossing: Vec<&OrgChange<'_>> =
                changes.iter().filter(|c| crosses(c, &a, &b)).collect();
            let congruence = met as f64 / needed as f64;
            Boundary {
                needed_pairs: needed,
                met_pairs: met,
                congruence,
                bridges: br.iter().take(5).map(|p| label(p)).collect(),
                crossing_changes: crossing.len(),
                barrier: congruence < 0.3 && br.len() <= 1 && needed >= 8,
                evidence: crossing
                    .iter()
                    .rev()
                    .take(8)
                    .map(|c| c.sha.to_string())
                    .collect(),
                a,
                b,
            }
        })
        .collect();
    boundaries.sort_by(|x, y| {
        y.barrier
            .cmp(&x.barrier)
            .then(y.needed_pairs.cmp(&x.needed_pairs))
    });
    let (need_all, met_all) = boundaries
        .iter()
        .fold((0, 0), |(n, m), b| (n + b.needed_pairs, m + b.met_pairs));
    let congruence = (need_all > 0).then(|| met_all as f64 / need_all as f64);

    // Islands and who to ask.
    let mut islands = Vec::new();
    let mut ask = Vec::new();
    for (a, counts) in &area_counts {
        let total: usize = counts.values().sum();
        if let Some((p, n)) = counts.iter().max_by_key(|(_, n)| **n) {
            let share = *n as f64 / total.max(1) as f64;
            if share >= 0.7 && total >= 10 {
                islands.push(Island {
                    area: a.to_string(),
                    person: label(p),
                    share,
                    changes: total,
                });
            }
        }
        if let Some(w) = area_people.get(a) {
            let mut v: Vec<(&&str, &f64)> = w.iter().collect();
            v.sort_by(|x, y| y.1.total_cmp(x.1));
            ask.push(AskAbout {
                area: a.to_string(),
                people: v.iter().take(3).map(|(p, _)| label(p)).collect(),
            });
        }
    }
    islands.sort_by_key(|i| std::cmp::Reverse(i.changes));
    islands.truncate(8);
    ask.sort_by(|a, b| {
        area_changes
            .get(b.area.as_str())
            .cmp(&area_changes.get(a.area.as_str()))
    });
    ask.truncate(16);

    let multi = teams.iter().filter(|t| t.members.len() >= 2).count();
    let mode = mode_for(active.len(), multi);
    let claims = test_claims(changes, &area_team, &boundaries, &islands);

    let barriers = boundaries.iter().filter(|b| b.barrier).count();
    let sentence = match mode {
        "solo" => format!(
            "One person's repository: {} areas, {} of them change together. No team structure to model.",
            all_areas.len(),
            couplings.len()
        ),
        _ => format!(
            "{} {} team{} among {} active people. {}{}",
            teams.len(),
            if declared { "declared" } else { "inferred" },
            if teams.len() == 1 { "" } else { "s" },
            active.len(),
            match barriers {
                _ if teams.len() < 2 => "No boundary between teams to measure.".to_string(),
                0 => "No barrier where the code couples teams.".to_string(),
                1 => "1 barrier: the code couples two teams whose people rarely meet in it."
                    .to_string(),
                n =>
                    format!("{n} barriers: the code couples teams whose people rarely meet in it."),
            },
            if islands.is_empty() {
                String::new()
            } else {
                format!(
                    " {} area{} only one person knows.",
                    islands.len(),
                    if islands.len() == 1 { "" } else { "s" }
                )
            }
        ),
    };
    let (teams, boundaries, islands) = if mode == "solo" {
        (Vec::new(), Vec::new(), Vec::new())
    } else {
        (teams, boundaries, islands)
    };
    OrgModel {
        mode: mode.into(),
        sentence,
        active_people: active.len(),
        teams,
        couplings,
        boundaries,
        islands,
        ask,
        congruence: if mode == "solo" { None } else { congruence },
        claims,
        declared,
    }
}

fn rate(x: usize, n: usize) -> f64 {
    if n == 0 { 0.0 } else { x as f64 / n as f64 }
}

/// Check the model's predictions on the most recent third of history.
fn test_claims(
    changes: &[OrgChange<'_>],
    area_team: &BTreeMap<String, String>,
    boundaries: &[Boundary],
    islands: &[Island],
) -> Vec<Claim> {
    let mut out = Vec::new();
    if changes.len() < 30 {
        return out;
    }
    let mut times: Vec<i64> = changes.iter().map(|c| c.time).collect();
    times.sort_unstable();
    let cut = times[times.len() * 2 / 3];
    let recent: Vec<&OrgChange<'_>> = changes.iter().filter(|c| c.time >= cut).collect();

    // Claim 1: changes that cross teams need more follow-up fixes than changes inside one team.
    let teams_of = |c: &OrgChange<'_>| -> BTreeSet<&String> {
        c.areas.iter().filter_map(|a| area_team.get(a)).collect()
    };
    let (mut nx, mut fx, mut ni, mut fi) = (0, 0, 0, 0);
    for c in &recent {
        let t = teams_of(c);
        if t.len() >= 2 {
            nx += 1;
            fx += usize::from(c.followed_by_fix);
        } else if t.len() == 1 {
            ni += 1;
            fi += usize::from(c.followed_by_fix);
        }
    }
    let p = "Changes that cross teams need more follow-up fixes than changes inside one team.";
    out.push(if nx < 10 || ni < 10 {
        Claim {
            prediction: p.into(),
            verdict: "not enough data".into(),
            detail: format!("{nx} crossing and {ni} inside-team changes in the recent third."),
        }
    } else {
        let (rx, ri) = (rate(fx, nx), rate(fi, ni));
        Claim {
            prediction: p.into(),
            verdict: if rx > ri { "held" } else { "did not hold" }.into(),
            detail: format!(
                "In the recent third: {:.0}% of {nx} crossing changes needed a follow-up fix, against {:.0}% of {ni} inside one team.",
                rx * 100.0,
                ri * 100.0
            ),
        }
    });

    // Claim 2: changes across a barrier fare worse than changes across a bridged boundary.
    let barrier_pairs: Vec<(&str, &str)> = boundaries
        .iter()
        .filter(|b| b.barrier)
        .map(|b| (b.a.as_str(), b.b.as_str()))
        .collect();
    if !barrier_pairs.is_empty() {
        let (mut nb, mut fb, mut no, mut fo) = (0, 0, 0, 0);
        for c in &recent {
            let t = teams_of(c);
            if t.len() < 2 {
                continue;
            }
            let across_barrier = barrier_pairs.iter().any(|(a, b)| {
                t.iter().any(|x| x.as_str() == *a) && t.iter().any(|x| x.as_str() == *b)
            });
            if across_barrier {
                nb += 1;
                fb += usize::from(c.followed_by_fix);
            } else {
                no += 1;
                fo += usize::from(c.followed_by_fix);
            }
        }
        let p = "Changes across a barrier need more follow-up fixes than changes across a bridged boundary.";
        out.push(if nb < 5 || no < 5 {
            Claim {
                prediction: p.into(),
                verdict: "not enough data".into(),
                detail: format!("{nb} changes across barriers and {no} across bridged boundaries in the recent third."),
            }
        } else {
            let (rb, ro) = (rate(fb, nb), rate(fo, no));
            Claim {
                prediction: p.into(),
                verdict: if rb > ro { "held" } else { "did not hold" }.into(),
                detail: format!(
                    "In the recent third: {:.0}% of {nb} changes across barriers needed a follow-up fix, against {:.0}% of {no} across bridged boundaries.",
                    rb * 100.0,
                    ro * 100.0
                ),
            }
        });
    }

    // Claim 3: islands stay islands (the same person keeps doing most of the work).
    if !islands.is_empty() {
        let p = "Areas only one person knows stay that way unless something changes.";
        let mut held = 0;
        let mut checked = 0;
        for isl in islands {
            let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
            for c in recent.iter().filter(|c| c.areas.contains(&isl.area)) {
                *counts.entry(c.author).or_default() += 1;
            }
            let total: usize = counts.values().sum();
            if total < 3 {
                continue;
            }
            checked += 1;
            let top = counts.values().max().copied().unwrap_or(0);
            if top as f64 / total as f64 >= 0.6 {
                held += 1;
            }
        }
        out.push(if checked == 0 {
            Claim {
                prediction: p.into(),
                verdict: "not enough data".into(),
                detail: "Too little recent work in those areas to check.".into(),
            }
        } else {
            Claim {
                prediction: p.into(),
                verdict: if held * 2 > checked { "held" } else { "did not hold" }.into(),
                detail: format!(
                    "In the recent third, one person still did most of the work in {held} of {checked} such areas."
                ),
            }
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_prefixes_pick_the_longest_owner() {
        let d = vec![
            ("platform".to_string(), vec!["crates".to_string()]),
            ("payments".to_string(), vec!["crates/pay/".to_string()]),
        ];
        assert_eq!(team_of_area("crates/pay", &d).as_deref(), Some("payments"));
        assert_eq!(team_of_area("crates/core", &d).as_deref(), Some("platform"));
        assert_eq!(team_of_area("docs", &d), None);
    }

    #[test]
    fn modes_follow_the_number_of_people() {
        assert_eq!(mode_for(1, 0), "solo");
        assert_eq!(mode_for(6, 2), "team");
        assert_eq!(mode_for(40, 7), "organisation");
    }
}
