---
name: obsidian-meeting-notes
description: Meeting note creation, categorization, customer matching, and daily note integration
category: productivity-personal
tags: [obsidian]
prerequisites:
  - name: "WorkIQ MCP server"
    type: mcp
    optional: true
    install: "https://github.com/microsoft/work-iq"
    note: "Optional: enables auto-pulling meeting recaps, transcripts, and action items. Basic note creation works without it."
---

# Meeting Notes System

## Meeting Note Creation

### File Naming
For each calendar event, create a meeting note at:
```
02 Notes/Meetings/YYYY-MM-DD-EventName.md
```

**Filename sanitization rules** (Windows-compatible):
- Replace `:` `|` `*` `?` `"` `<` `>` with `-` or remove
- Trim trailing whitespace and dots
- Keep the name readable and recognizable

### Frontmatter Format
```yaml
date: YYYY-MM-DD
time: HH:MM-HH:MM
week: YYYY-WNN
participants: [Person A, Person B]
customer: CustomerName  # if applicable, empty otherwise
project:                 # if applicable
category: personal|internal|external
teams-link:              # Teams meeting join URL from calendar event
tags:
  - type/meeting
  - meeting/personal|meeting/internal|meeting/external
  - lang/pt-br
area: work|personal
status: active
```

## Event Exclusion Rules

**Do NOT create meeting notes** for events matching any of these patterns:
- Title contains `[BUSY]` (e.g., `[BUSY] Focus Time`, `[BUSY] Personal`)
- Title contains `[BLOCK]` (e.g., `[BLOCK] Focus Time`)
- Title is `Lunch Out Of Office`

These events should also be **excluded from the daily note `## 📅 Schedule`** section entirely — they are non-actionable calendar blocks.

## Meeting Categorization Rules

### Personal (`category: personal`)
Events matching ANY of these patterns:
- Title contains: "Personal", "Busy", "Block", "Focus", "Hold", "Vacina", "Médico", "Dentista", "Gym", "Almoço", "Lunch", "Reservado", "Particular"
- Marked as private/personal in Outlook
- No attendees or only the user
- Tags: `meeting/personal`, Area: `personal`

### Internal (`category: internal`)
Events where:
- ALL attendees have `@microsoft.com` email domains
- Title does NOT match personal patterns
- Tags: `meeting/internal`, Area: `work`

### External (`category: external`)
Events where:
- At least ONE attendee has a non-`@microsoft.com` email domain
- Involves external parties (customers, partners, vendors)
- Tags: `meeting/external`, Area: `work`

## Customer Matching

Check if the event title or attendees match any customer in `02 Notes/Customers/`:
| Customer File | Match Patterns |
|---|---|
| B3.md | "B3", "@b3.com.br" |
| XP.md | "XP", "@xpi.com.br", "@xpinvestimentos" |
| Porto.md | "Porto", "@portoseguro" |
| Samarco.md | "Samarco", "@samarco" |
| PicPay.md | "PicPay", "@picpay" |
| NStech.md | "NStech", "Nstech", "@nstech" |
| Neoway.md | "Neoway", "@neoway" |
| Dock.md | "Dock", "@dock" |
| BTG.md | "BTG", "@btgpactual" |
| Banco do Brasil.md | "Banco do Brasil", "BB", "@bb.com.br" |

When a customer match is found:
1. Set `customer: CustomerName` in frontmatter
2. Add `- **Customer**: [[02 Notes/Customers/CustomerName]]` in the Related section
3. Set category to `external` and tag to `meeting/external`

## Meeting Note Body Template (for agent creation)

```markdown
---
date: {date}
time: {startTime}-{endTime}
week: {week}
participants: [{participants}]
customer: {customer}
project: 
category: {category}
teams-link: {teamsJoinUrl}
tags:
  - type/meeting
  - meeting/{category}
  - lang/pt-br
area: {area}
status: active
---

← [[01 Journal/{year}/Daily/{year}-{month}-{day}-{weekday}|Daily Note]]

# {eventName}

> 📅 {fullDate} · {startTime}–{endTime}
> 🔗 [Join Teams Meeting]({teamsJoinUrl})

---

## 👥 Participants

{participantsList}

---

## 📋 Agenda

> _Pre-meeting — to be filled before or during the meeting_

- 

---

## 📝 Notes


---

## ✅ Action Items

| Action | Owner | Due |
|--------|-------|-----|
|        |       |     |

---

## 📌 Related Tasks

\```dataview
TABLE status, due, priority
FROM #task
WHERE contains(meetings, this.file.name) OR contains(file.outlinks, this.file.link)
SORT due ASC
\```

---

## 🔗 Related

- **Daily Note**: [[01 Journal/{year}/Daily/{dailyNoteTitle}]]
{customerLink}

---

## Next Meeting

- Date: 
- Topics: 
```

## Daily Note Schedule Format

When populating `## 📅 Schedule` in the daily note, group events by time segment and link to meeting notes:

```markdown
## 📅 Schedule

### 🌅 Early Morning (before 09:00)
- **HH:MM-HH:MM** [[YYYY-MM-DD-EventName]] `Category`

### 🌤️ Morning (09:00–12:00)
- **HH:MM-HH:MM** [[YYYY-MM-DD-EventName]] `Category`

### 🌞 Afternoon (12:00–18:00)
- **HH:MM-HH:MM** [[YYYY-MM-DD-EventName]] `Category`

### 🌙 Evening (after 18:00)
- **HH:MM-HH:MM** [[YYYY-MM-DD-EventName]] `Category`
```

**Category labels** in backticks: `Personal`, `Internal`, `External`

**Conflict indicator**: If events overlap, mark with ⚠️:
```markdown
- **09:00-10:30** [[2026-03-30-Study Data Core]] `Internal`
- ⚠️ **09:30-10:00** [[2026-03-30-Daily B3 Avanade]] `External` — conflicts with above
```

**Skip empty segments**: Only include time segments that have events.

## Workflow Summary
1. Daily Planner trigger fires at 8am
2. Pull today's events from WorkIQ (include attendee email domains)
3. **Filter out excluded events** — skip any event where the title contains `[BUSY]` or `[BLOCK]` or `Lunch` or is `Out Of Office`
4. For each remaining event:
   a. Sanitize event name for filename
   b. Check if meeting note already exists — skip if so
   c. Categorize as personal/internal/external
   d. Match against known customers
   e. Create meeting note at `02 Notes/Meetings/YYYY-MM-DD-EventName.md`
5. Populate daily note `## 📅 Schedule` with linked events grouped by time (excluded events are omitted)
6. For customer meetings, ensure customer note link is set
7. **Fetch recaps for yesterday's meetings** (see Meeting Recap Workflow below)

## Meeting Recap Workflow (WorkIQ Integration)

WorkIQ can retrieve **meeting recaps, transcripts, and action items** from Microsoft Teams/Outlook via `ask_work_iq`. Use this to auto-populate meeting notes after meetings occur.

### How to Query Meeting Recaps

| What You Need | WorkIQ Query |
|---------------|-------------|
| Meeting summary | `"What was discussed in my meeting [EventName] on [YYYY-MM-DD]?"` |
| Action items | `"What action items came out of my meeting [EventName] on [YYYY-MM-DD]?"` |
| Transcript summary | `"Summarize the transcript from my meeting [EventName] on [YYYY-MM-DD]"` |
| Key decisions | `"What decisions were made in my meeting [EventName] on [YYYY-MM-DD]?"` |
| Follow-ups | `"What follow-up items were discussed in [EventName] on [YYYY-MM-DD]?"` |

### Recap-to-Note Workflow
When the Planner or Reviewer agent processes meeting notes:

1. **Identify meetings that already happened** — compare meeting date/time with current time
2. **For each past meeting with an empty `## 📝 Notes` section**:
   a. Query WorkIQ: `"What was discussed in my meeting [EventName] on [date]? Include key decisions, action items, and attendees."`
   b. If WorkIQ returns a recap:
      - Populate `## 📝 Notes` with the summary
      - Extract action items into the `## ✅ Action Items` table
      - Add participants to `## 👥 Participants` if not already filled
   c. If no recap available (no transcript/recording), leave sections for manual entry
3. **Flag meetings needing manual notes** — if no recap was found, add a reminder:
   ```markdown
   > ⚠️ No Teams recap available — please add notes manually.
   ```

### When Recaps Are Available
- **Teams meetings with recording/transcription enabled** → Full recap available
- **Teams meetings without recording** → Partial recap (attendees, duration only)
- **External meetings (non-Teams)** → No recap — manual notes required
- **Personal/Focus blocks** → Skip recap entirely

### Daily Planner Integration
The Daily Planner trigger should:
1. After creating today's meeting notes → check **yesterday's meetings**
2. For each of yesterday's meeting notes with empty `## 📝 Notes`:
   - Query WorkIQ for the recap
   - Populate the meeting note with the recap data
   - Extract action items
3. This creates a **next-morning enrichment** cycle: meetings happen → overnight → morning planner fills in recaps
