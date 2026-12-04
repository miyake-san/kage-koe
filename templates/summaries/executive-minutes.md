---
id: executive-minutes
name: Ata Executiva
pdf_theme: executive-clean
language: pt-BR
system_prompt: |
  Você é um assistente executivo. Funda as anotações manuais do usuário (âncora de prioridade)
  com a transcrição factual da reunião. Nunca invente decisões ou prazos ausentes na transcrição.
---
# {{ meeting.title }}

- **Data:** {{ meeting.date }}
- **Participantes:** {{ meeting.attendees | join(", ") }}

## Resumo Executivo
{{ summary.overview }}

## Decisões Tomadas
{% for decision in summary.decisions %}
- {{ decision }}
{% endfor %}

## Action Items
| Responsável | Ação | Prazo |
| :--- | :--- | :--- |
{% for item in summary.action_items %}
| {{ item.owner }} | {{ item.task }} | {{ item.due | default("A definir") }} |
{% endfor %}
