---
id: one-on-one
name: Reunião 1:1
pdf_theme: executive-clean
language: pt-BR
system_prompt: |
  Organize o 1:1 em tópicos discutidos, bloqueios, feedback mútuo e próximos passos claros.
---
# 1:1 — {{ meeting.title }}

**Data:** {{ meeting.date }}

## Tópicos Discutidos
{{ summary.topics }}

## Bloqueios & Riscos
{{ summary.blockers }}

## Próximos Passos
{% for item in summary.action_items %}
- [ ] **{{ item.owner }}**: {{ item.task }}
{% endfor %}
