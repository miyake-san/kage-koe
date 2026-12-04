# Mermaid Themes & Styling Reference

Use light theme by default for GitHub/Markdown docs and dark theme when requested for dark-mode decks or UIs. Every `%%{init}` directive must sit on **line 1** of the Mermaid block, and every `classDef` must be declared before any node references.

## Light Theme (`%%{init}`)

### Architecture / Flowchart
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#E8EAF6','primaryTextColor': '#1A237E','primaryBorderColor': '#3949AB','lineColor': '#546E7A','secondaryColor': '#E3F2FD','tertiaryColor': '#F3E5F5','background': '#FAFAFA','fontSize': '14px'}}}%%
```

### Sequence Diagram
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'actorBkg': '#E8EAF6','actorBorder': '#3949AB','actorTextColor': '#1A237E','activationBkgColor': '#E3F2FD','activationBorderColor': '#1565C0','noteBkgColor': '#FFFDE7','noteBorderColor': '#F57F17','signalColor': '#546E7A','signalTextColor': '#263238','fontSize': '13px'}}}%%
```

### Error / Recovery Flowchart
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#FFEBEE','primaryBorderColor': '#C62828','primaryTextColor': '#B71C1C','lineColor': '#B71C1C','tertiaryColor': '#FFF8E1'}}}%%
```

### Standard Light `classDef` Palette (WCAG AA Contrast)
```text
classDef orchestrator fill:#E3F2FD,stroke:#1565C0,stroke-width:2px,color:#0D47A1,font-weight:bold
classDef agent        fill:#E8EAF6,stroke:#3949AB,stroke-width:1.5px,color:#1A237E,font-weight:bold
classDef tool         fill:#E8F5E9,stroke:#2E7D32,stroke-width:1px,color:#1B5E20
classDef external     fill:#FFF3E0,stroke:#E65100,stroke-width:1px,color:#BF360C,stroke-dasharray:4 2
classDef storage      fill:#F3E5F5,stroke:#6A1B9A,stroke-width:1px,color:#4A148C
classDef memory       fill:#FCE4EC,stroke:#880E4F,stroke-width:1px,color:#880E4F
classDef decision     fill:#FFF3E0,stroke:#E65100,color:#BF360C,font-weight:bold
classDef terminal     fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20,font-weight:bold
classDef error        fill:#FFEBEE,stroke:#C62828,color:#B71C1C,stroke-dasharray:3 2
classDef human        fill:#FCE4EC,stroke:#880E4F,stroke-width:1px,color:#880E4F
classDef unknown      fill:#F5F5F5,stroke:#757575,stroke-dasharray:5 3,color:#424242,font-style:italic
```

## Dark Theme (`%%{init}`)

### Architecture / Flowchart (Dark)
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#2D2D3F','primaryTextColor': '#E8EAF6','primaryBorderColor': '#7986CB','lineColor': '#90A4AE','secondaryColor': '#1A237E','tertiaryColor': '#311B92','background': '#1E1E2E','fontSize': '14px'}}}%%
```

### Standard Dark `classDef` Palette (WCAG AA Contrast)
```text
classDef orchestrator fill:#1A237E,stroke:#7986CB,stroke-width:2px,color:#E8EAF6,font-weight:bold
classDef agent        fill:#283593,stroke:#5C6BC0,stroke-width:1.5px,color:#E8EAF6,font-weight:bold
classDef tool         fill:#1B5E20,stroke:#66BB6A,stroke-width:1px,color:#E8F5E9
classDef external     fill:#BF360C,stroke:#FF9800,stroke-width:1px,color:#FFF3E0,stroke-dasharray:4 2
classDef storage      fill:#4A148C,stroke:#BA68C8,stroke-width:1px,color:#F3E5F5
classDef decision     fill:#BF360C,stroke:#FF7043,color:#FBE9E7,font-weight:bold
classDef terminal     fill:#1B5E20,stroke:#66BB6A,color:#E8F5E9,font-weight:bold
classDef error        fill:#B71C1C,stroke:#EF5350,color:#FFEBEE,stroke-dasharray:3 2
classDef human        fill:#880E4F,stroke:#F06292,stroke-width:1px,color:#FCE4EC
classDef unknown      fill:#37474F,stroke:#B0BEC5,stroke-dasharray:5 3,color:#ECEFF1,font-style:italic
```

## `linkStyle` Edge Typing

Apply after all edge definitions using 0-based edge indices (or `linkStyle default` first):
```text
linkStyle default stroke:#546E7A,stroke-width:1.5px
linkStyle 0 stroke:#1565C0,stroke-width:2px
linkStyle 1 stroke:#2E7D32,stroke-width:1.5px
linkStyle 2 stroke:#6A1B9A,stroke-dasharray:4 2
linkStyle 3 stroke:#C62828,stroke-dasharray:2 2
```
