//! The insights as one self-contained, beautiful HTML page (no external requests).

use crate::Insights;
use std::fmt::Write as _;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn pc(x: f64) -> String {
    format!("{:.0}%", (x * 100.0).clamp(0.0, 100.0))
}

fn bar(x: f64, class: &str) -> String {
    format!(
        "<span class=\"bar {class}\" role=\"img\" aria-label=\"{}\"><i style=\"width:{:.1}%\"></i></span>",
        pc(x),
        (x * 100.0).clamp(0.0, 100.0)
    )
}

const CSS: &str = r#"
:root{--bg:#0B0B10;--panel:#14141C;--panel2:#1B1B26;--line:#2A2A3A;--text:#EDEBFA;--dim:#9A98B3;--lav:#B9A6FF;--lav2:#8E78F0;--gold:#E8C468;--mint:#7EE2B8;--coral:#FF7A7A;--amber:#F2A65A}
@media (prefers-color-scheme: light){:root{--bg:#FAF9FF;--panel:#FFFFFF;--panel2:#F3F0FF;--line:#E4E0F5;--text:#17151F;--dim:#605C78;--lav:#6E56CF;--lav2:#8E78F0;--gold:#A87C12;--mint:#1F9D6B;--coral:#D64545;--amber:#B86A16}}
*{box-sizing:border-box}html,body{margin:0;background:var(--bg);color:var(--text);font:15px/1.55 ui-sans-serif,system-ui,-apple-system,"Segoe UI",Inter,Roboto,sans-serif;-webkit-font-smoothing:antialiased}
.wrap{max-width:1180px;margin:0 auto;padding:40px 28px 80px}
.brand{display:flex;align-items:center;gap:10px;color:var(--dim);font-size:13px;letter-spacing:.14em;text-transform:uppercase}
.brand b{color:var(--lav)}.mark{width:22px;height:22px;border-radius:7px;background:conic-gradient(from 210deg,var(--lav),var(--gold),var(--lav2),var(--lav));box-shadow:0 0 22px rgba(185,166,255,.45)}
h1{font-size:44px;line-height:1.08;margin:18px 0 8px;letter-spacing:-.02em;font-weight:750}
h1 em{font-style:normal;background:linear-gradient(90deg,var(--lav),var(--gold));-webkit-background-clip:text;background-clip:text;color:transparent}
.sub{color:var(--dim);font-size:16px;max-width:760px}
h2{font-size:13px;letter-spacing:.16em;text-transform:uppercase;color:var(--lav);margin:56px 0 16px;font-weight:650}
.tiles{display:grid;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:14px;margin-top:30px}
.tile{background:linear-gradient(180deg,var(--panel2),var(--panel));border:1px solid var(--line);border-radius:16px;padding:18px 18px 16px;position:relative;overflow:hidden}
.tile:after{content:"";position:absolute;inset:0;background:linear-gradient(120deg,rgba(255,255,255,.06),transparent 40%);pointer-events:none}
.tile .v{font-size:32px;font-weight:750;letter-spacing:-.02em}.tile .k{color:var(--dim);font-size:13px;margin-top:2px}
.tile.hero{grid-column:span 2;border-color:rgba(232,196,104,.45);box-shadow:0 0 0 1px rgba(232,196,104,.15),0 20px 60px -30px rgba(232,196,104,.45)}
.tile.hero .v{color:var(--gold);font-size:44px}
.plan{counter-reset:s;display:grid;gap:12px}
.step{display:grid;grid-template-columns:44px 1fr auto;gap:14px;align-items:start;background:var(--panel);border:1px solid var(--line);border-radius:16px;padding:16px 18px}
.step:before{counter-increment:s;content:counter(s);width:34px;height:34px;border-radius:10px;display:grid;place-items:center;font-weight:750;background:linear-gradient(135deg,var(--lav),var(--lav2));color:#0B0B10}
.step h3{margin:2px 0 4px;font-size:17px}.step p{margin:0;color:var(--dim)}
.step code,.mono{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;font-size:12.5px;background:var(--panel2);border:1px solid var(--line);border-radius:8px;padding:2px 8px;display:inline-block;margin-top:8px;color:var(--text)}
.hrs{color:var(--gold);font-weight:700;white-space:nowrap;font-size:15px}
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(270px,1fr));gap:14px}
.card{background:var(--panel);border:1px solid var(--line);border-radius:16px;padding:16px 18px}
.card h3{margin:0 0 6px;font-size:16px}.dim{color:var(--dim)}
.chips{display:flex;flex-wrap:wrap;gap:6px;margin:8px 0}.chip{font-size:12px;padding:3px 9px;border-radius:999px;border:1px solid var(--line);background:var(--panel2);color:var(--text)}
.bar{display:inline-block;width:120px;height:8px;border-radius:99px;background:var(--panel2);border:1px solid var(--line);vertical-align:middle;overflow:hidden}
.bar i{display:block;height:100%;border-radius:99px;background:linear-gradient(90deg,var(--lav2),var(--lav))}
.bar.gold i{background:linear-gradient(90deg,#C99A2E,var(--gold))}.bar.mint i{background:var(--mint)}.bar.coral i{background:var(--coral)}.bar.amber i{background:var(--amber)}
table{width:100%;border-collapse:separate;border-spacing:0;background:var(--panel);border:1px solid var(--line);border-radius:16px;overflow:hidden}
th,td{padding:11px 14px;text-align:left;border-bottom:1px solid var(--line);vertical-align:middle}th{font-size:12px;letter-spacing:.08em;text-transform:uppercase;color:var(--dim);font-weight:600;background:var(--panel2)}
tr:last-child td{border-bottom:0}td.n{font-variant-numeric:tabular-nums}
.badge{font-size:12px;padding:3px 10px;border-radius:999px;font-weight:650;white-space:nowrap}
.b-ready{background:rgba(126,226,184,.14);color:var(--mint)}.b-tests{background:rgba(242,166,90,.14);color:var(--amber)}.b-care{background:rgba(255,122,122,.13);color:var(--coral)}
.vs{display:grid;grid-template-columns:150px 1fr 60px;gap:10px;align-items:center;margin:8px 0}.vs .bar{width:100%}
.quote{font-size:18px;line-height:1.5;border-left:3px solid var(--gold);padding:4px 0 4px 18px;margin:0 0 18px}
ul.clean{list-style:none;padding:0;margin:0;display:grid;gap:8px}ul.clean li{background:var(--panel);border:1px solid var(--line);border-radius:12px;padding:10px 14px}
footer{margin-top:60px;color:var(--dim);font-size:13px;border-top:1px solid var(--line);padding-top:18px}
@media (max-width:760px){h1{font-size:32px}.tile.hero{grid-column:span 1}.step{grid-template-columns:40px 1fr}.hrs{grid-column:2}}
"#;

/// Render the insights page.
pub fn insights_html(i: &Insights) -> String {
    let s = &i.summary;
    let mut o = String::new();
    let _ = write!(
        o,
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Launchpad insights · {}</title><style>{CSS}</style></head><body><main class=\"wrap\">",
        esc(&s.repos.join(", "))
    );
    let _ = write!(
        o,
        "<div class=\"brand\"><span class=\"mark\" aria-hidden=\"true\"></span><b>Launchpad</b> insights</div>\
         <h1>{}, read from git. <em>Here is where agents multiply your team.</em></h1>\
         <p class=\"sub\">{} commits by {} people over the last {} days, across {} areas of the code. Nothing left this machine.</p>",
        esc(&s.repos.join(" + ")),
        s.human_commits,
        s.contributors,
        s.days,
        s.areas
    );
    let lead = s
        .lead_time_median_hours
        .map(|h| {
            if h >= 48.0 {
                format!("{:.1} d", h / 24.0)
            } else {
                format!("{h:.0} h")
            }
        })
        .unwrap_or_else(|| "n/a".into());
    let _ = write!(
        o,
        "<section class=\"tiles\" aria-label=\"Summary\">\
         <div class=\"tile hero\"><div class=\"v\">{:.0} h<span style=\"font-size:20px\"> / month</span></div><div class=\"k\">of work agents could take on, about {:.1} engineers' worth</div></div>\
         <div class=\"tile\"><div class=\"v\">{}</div><div class=\"k\">teams inferred</div></div>\
         <div class=\"tile\"><div class=\"v\">{}</div><div class=\"k\">changes ship with tests</div></div>\
         <div class=\"tile\"><div class=\"v\">{}</div><div class=\"k\">reworked within 2 weeks</div></div>\
         <div class=\"tile\"><div class=\"v\">{}</div><div class=\"k\">median lead time</div></div></section>",
        i.capacity_hours_per_month,
        i.capacity_engineers,
        i.teams.len(),
        pc(s.with_tests_share),
        pc(s.rework_share),
        lead
    );

    let _ = write!(o, "<h2>The plan</h2><section class=\"plan\">");
    for st in &i.plan {
        let _ = write!(
            o,
            "<article class=\"step\"><div><h3>{}</h3><p>{}</p>",
            esc(&st.title),
            esc(&st.detail)
        );
        if let Some(c) = &st.command {
            let _ = write!(o, "<code>{}</code>", esc(c));
        }
        let _ = write!(
            o,
            "</div><div class=\"hrs\">{}</div></article>",
            st.hours_per_month
                .map(|h| format!("≈ {h:.0} h/mo"))
                .unwrap_or_default()
        );
    }
    o.push_str("</section>");

    if let Some(p) = &i.practice {
        let _ = write!(
            o,
            "<h2>From one person's habit to everyone's workflow</h2><div class=\"card\"><p class=\"quote\">{}</p>\
             <div class=\"vs\"><span>Tests with changes · top {}</span>{}<b>{}</b></div>\
             <div class=\"vs\"><span class=\"dim\">the other {}</span>{}<b>{}</b></div>\
             <div class=\"vs\"><span>Followed by a fix · top</span>{}<b>{}</b></div>\
             <div class=\"vs\"><span class=\"dim\">the others</span>{}<b>{}</b></div></div>",
            esc(&p.statement),
            p.top_group,
            bar(p.top_tests_share, "mint"),
            pc(p.top_tests_share),
            p.contributors_compared - p.top_group,
            bar(p.rest_tests_share, ""),
            pc(p.rest_tests_share),
            bar(p.top_followed_by_fix, "mint"),
            pc(p.top_followed_by_fix),
            bar(p.rest_followed_by_fix, "coral"),
            pc(p.rest_followed_by_fix)
        );
    }

    let _ = write!(
        o,
        "<h2>What can move to agents</h2><table><thead><tr><th>Kind of work</th><th>Changes</th><th>Workflow</th><th>Agents take</th><th>Hours / month</th><th>Mostly in</th></tr></thead><tbody>"
    );
    let max_h = i
        .opportunities
        .iter()
        .map(|x| x.hours_per_month)
        .fold(1.0_f64, f64::max);
    for x in &i.opportunities {
        let _ = write!(
            o,
            "<tr><td><b>{}</b><div class=\"dim\" style=\"font-size:12.5px\">{}</div></td><td class=\"n\">{}{}</td><td><span class=\"chip\">{}</span></td><td class=\"n\">{}</td><td class=\"n\">{} <b style=\"color:var(--gold)\">{:.0}</b></td><td>{}</td></tr>",
            esc(&x.kind),
            esc(&x.examples.first().cloned().unwrap_or_default()),
            x.changes,
            if x.already_automated > 0 {
                format!(" <span class=\"dim\">+{} bots</span>", x.already_automated)
            } else {
                String::new()
            },
            esc(&x.workflow),
            pc(x.agent_share),
            bar(x.hours_per_month / max_h, "gold"),
            x.hours_per_month,
            esc(&x.top_areas.join(", "))
        );
    }
    o.push_str("</tbody></table>");

    let _ = write!(
        o,
        "<h2>Teams, inferred from who works where</h2><section class=\"grid\">"
    );
    for t in &i.teams {
        let _ = write!(
            o,
            "<article class=\"card\"><h3>{}</h3><div class=\"dim\">{} people · {} of all work</div><div class=\"chips\">{}</div><div>{}</div><div class=\"dim\" style=\"margin-top:8px;font-size:13px\">Core: {}</div></article>",
            esc(&t.name),
            t.members,
            pc(t.share),
            t.areas
                .iter()
                .take(6)
                .map(|a| format!("<span class=\"chip\">{}</span>", esc(a)))
                .collect::<String>(),
            bar(t.share, ""),
            esc(&t.core.join(", "))
        );
    }
    o.push_str("</section>");

    let _ = write!(
        o,
        "<h2>Where agents are ready today</h2><table><thead><tr><th>Area</th><th>Changes</th><th>With tests</th><th>Reworked</th><th>Readiness</th><th>Verdict</th></tr></thead><tbody>"
    );
    for a in i.areas.iter().take(25) {
        let (cls, b) = match a.verdict.as_str() {
            "ready" => ("b-ready", "mint"),
            "needs tests first" => ("b-tests", "amber"),
            _ => ("b-care", "coral"),
        };
        let _ = write!(
            o,
            "<tr><td><b>{}</b><div class=\"dim\" style=\"font-size:12.5px\">{}</div></td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td>{}</td><td><span class=\"badge {cls}\">{}</span></td></tr>",
            esc(&a.name),
            esc(&a.why),
            a.commits,
            pc(a.with_tests_share),
            pc(a.rework_share),
            bar(a.readiness, b),
            esc(&a.verdict)
        );
    }
    o.push_str("</tbody></table>");

    let _ = write!(
        o,
        "<h2>Where time goes</h2><section class=\"grid\"><div class=\"card\"><h3>Fixed again and again</h3><ul class=\"clean\">"
    );
    for h in i.hotspots.iter().take(6) {
        let _ = write!(
            o,
            "<li><span class=\"mono\" style=\"margin:0\">{}</span><div class=\"dim\">{} fixes in {} changes · {} people</div></li>",
            esc(&h.file),
            h.fixes,
            h.changes,
            h.authors
        );
    }
    if i.hotspots.is_empty() {
        o.push_str("<li class=\"dim\">No file was fixed repeatedly.</li>");
    }
    let _ = write!(
        o,
        "</ul></div><div class=\"card\"><h3>Many hands</h3><ul class=\"clean\">"
    );
    for h in i.many_hands.iter().take(6) {
        let _ = write!(
            o,
            "<li><span class=\"mono\" style=\"margin:0\">{}</span><div class=\"dim\">{} people in {} changes: hand-offs cost time</div></li>",
            esc(&h.file),
            h.authors,
            h.changes
        );
    }
    if i.many_hands.is_empty() {
        o.push_str("<li class=\"dim\">No file had six or more authors.</li>");
    }
    let _ = write!(
        o,
        "</ul></div><div class=\"card\"><h3>Single owners</h3><ul class=\"clean\">"
    );
    for s1 in i.single_owner.iter().take(6) {
        let _ = write!(o, "<li>{}</li>", esc(s1));
    }
    if i.single_owner.is_empty() {
        o.push_str("<li class=\"dim\">No area depends on one person.</li>");
    }
    o.push_str("</ul></div></section>");

    let h = &i.hours;
    let _ = write!(
        o,
        "<footer>{}<p>Hours per change assumed: dependency update {}, small fix {}, docs {}, tests {}, refactor {}, chore {}, small feature {}. Generated by <b>launchpad insights</b>.</p></footer></main></body></html>",
        i.notes
            .iter()
            .map(|n| format!("<p>{}</p>", esc(n)))
            .collect::<String>(),
        h.dependency_update,
        h.small_fix,
        h.docs,
        h.tests,
        h.refactor,
        h.chore,
        h.small_feature
    );
    o
}
