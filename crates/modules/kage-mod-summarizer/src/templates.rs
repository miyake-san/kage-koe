//! Templates MiniJinja com frontmatter YAML (RFC 04 §3.2.2). Modo *strict undefined*.

use serde_json::Value;

const EXECUTIVE_MINUTES: &str =
    include_str!("../../../../templates/summaries/executive-minutes.md");
const ONE_ON_ONE: &str = include_str!("../../../../templates/summaries/one-on-one.md");

/// Template já separado em frontmatter (YAML) e corpo (MiniJinja).
#[derive(Debug, Clone)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub frontmatter: Value,
    pub system_prompt: String,
    pub body: String,
}

/// Devolve um template embutido por `id` (catálogo de fábrica).
pub fn builtin(id: &str) -> Option<Template> {
    let src = match id {
        "executive-minutes" => EXECUTIVE_MINUTES,
        "one-on-one" => ONE_ON_ONE,
        _ => return None,
    };
    parse_template(id, src)
}

/// Separa frontmatter YAML do corpo e parseia os campos relevantes.
pub fn parse_template(id: &str, src: &str) -> Option<Template> {
    let raw = src.strip_prefix("---\n")?;
    let close = raw.find("\n---")?;
    let yaml = &raw[..close];
    let body = &raw[close + 4..]; // pula "\n---"
    let frontmatter: Value = serde_yml::from_str(yaml).ok()?;
    let name = frontmatter
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();
    let system_prompt = frontmatter
        .get("system_prompt")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some(Template {
        id: id.to_string(),
        name,
        frontmatter,
        system_prompt,
        body: body.to_string(),
    })
}

/// Renderiza o corpo MiniJinja com `meeting`, `summary`, `notes` e `provenance`
/// (modo *strict undefined*). Devolve o markdown renderizado.
pub fn render(
    t: &Template,
    meeting: &Value,
    summary: &Value,
    notes: &Value,
    provenance: &Value,
) -> Result<String, String> {
    let mut env = minijinja::Environment::new();
    env.set_undefined_behavior(minijinja::UndefinedBehavior::Strict);
    env.add_template(&t.id, &t.body)
        .map_err(|e| e.to_string())?;
    let tmpl = env.get_template(&t.id).map_err(|e| e.to_string())?;
    let ctx = minijinja::Value::from_serialize(serde_json::json!({
        "meeting": meeting,
        "summary": summary,
        "notes": notes,
        "provenance": provenance,
    }));
    tmpl.render(ctx).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_parse_and_render_golden() {
        for id in ["executive-minutes", "one-on-one"] {
            let t = builtin(id).unwrap();
            assert!(!t.body.is_empty());
            let meeting = serde_json::json!({
                "title": "Revisão Q3",
                "date": "2026-12-11",
                "attendees": ["Ana Silva", "Maria"],
            });
            let summary = serde_json::json!({
                "overview": "Fechamos o plano.",
                "decisions": ["Auditoria fiscal"],
                "action_items": [{"owner":"Ana","task":"Contratar","due":"A definir"}],
                "topics": "Orçamento",
                "blockers": "Nenhum",
            });
            let notes = serde_json::json!("");
            let prov = serde_json::json!({"template_id": id, "provider_used": "mock", "generated_at": "2026-12-11T00:00:00Z"});
            let out = render(&t, &meeting, &summary, &notes, &prov).unwrap();
            assert!(out.contains("Revisão Q3"));
            match id {
                "executive-minutes" => assert!(out.contains("Auditoria fiscal")),
                "one-on-one" => assert!(out.contains("Orçamento")),
                _ => {}
            }
            assert!(out.contains("Ana"));
        }
    }

    #[test]
    fn strict_undefined_fails_on_missing_field() {
        let t = builtin("executive-minutes").unwrap();
        let meeting = serde_json::json!({"title": "x", "date": "d", "attendees": []});
        let summary = serde_json::json!({"overview": "o"}); // sem decisions/action_items
        let notes = serde_json::json!("");
        let prov = serde_json::json!({"template_id": "executive-minutes", "provider_used": "m", "generated_at": "g"});
        let res = render(&t, &meeting, &summary, &notes, &prov);
        assert!(
            res.is_err(),
            "strict undefined deveria falhar em `decisions` ausente"
        );
    }
}
