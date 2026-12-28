---
name: Parley
description: Self-hosted Discord meeting notes, laid out like a studio track sheet.
colors:
  graphite-ground: "#161412"
  graphite-rail: "#110f0e"
  graphite-surface: "#1e1b18"
  graphite-hover: "#282420"
  rule: "#36312b"
  control-edge: "#746b60"
  paper: "#efe9df"
  paper-secondary: "#b3aa9c"
  paper-muted: "#958c7f"
  vu-amber: "#f0a640"
  on-amber: "#161412"
  record-red: "#e5484d"
  pencil-brick: "#d9776b"
  pencil-sage: "#7fa7a0"
  pencil-lilac: "#a58fd0"
  pencil-ochre: "#d2b25c"
  pencil-moss: "#8fb46a"
  pencil-cobalt: "#6f9fd8"
typography:
  counter:
    fontFamily: "Barlow Condensed, Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "44px"
    fontWeight: 600
    lineHeight: "44px"
    fontFeature: "tnum"
  headline:
    fontFamily: "Barlow Condensed, Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1.875rem"
    fontWeight: 600
    lineHeight: "2.25rem"
    letterSpacing: "-0.005em"
  title:
    fontFamily: "Barlow Condensed, Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1.125rem"
    fontWeight: 600
    lineHeight: "1.5rem"
    letterSpacing: "0.005em"
  tab:
    fontFamily: "Barlow Condensed, Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "17px"
    fontWeight: 600
    lineHeight: "24px"
  speaker:
    fontFamily: "Barlow Condensed, Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "15px"
    fontWeight: 600
    lineHeight: "20px"
  column-head:
    fontFamily: "Barlow Condensed, Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "13px"
    fontWeight: 600
    lineHeight: "18px"
  reading:
    fontFamily: "Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "16px"
    fontWeight: 400
    lineHeight: "26px"
  lead:
    fontFamily: "Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "15px"
    fontWeight: 400
    lineHeight: "24px"
  body:
    fontFamily: "Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "14px"
    fontWeight: 400
    lineHeight: "20px"
    fontFeature: "tnum"
  meta:
    fontFamily: "Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "13px"
    fontWeight: 400
    lineHeight: "18px"
    fontFeature: "tnum"
  caption:
    fontFamily: "Barlow, ui-sans-serif, system-ui, sans-serif"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: "16px"
rounded:
  mark: "3px"
  control: "6px"
  panel: "8px"
  full: "9999px"
spacing:
  "1": "4px"
  "2": "8px"
  "3": "12px"
  "4": "16px"
  "6": "24px"
  "8": "32px"
components:
  button:
    backgroundColor: "{colors.graphite-surface}"
    textColor: "{colors.paper}"
    rounded: "{rounded.control}"
    padding: "0 14px"
    height: "32px"
  button-hover:
    backgroundColor: "{colors.graphite-hover}"
  button-quiet:
    textColor: "{colors.paper-secondary}"
    rounded: "{rounded.control}"
    padding: "0 14px"
    height: "32px"
  button-quiet-hover:
    backgroundColor: "{colors.graphite-hover}"
    textColor: "{colors.paper}"
  button-primary:
    backgroundColor: "{colors.vu-amber}"
    textColor: "{colors.on-amber}"
    rounded: "{rounded.control}"
    padding: "0 14px"
    height: "32px"
  input:
    backgroundColor: "{colors.graphite-rail}"
    textColor: "{colors.paper}"
    rounded: "{rounded.control}"
    padding: "0 12px"
    height: "36px"
  alert:
    textColor: "{colors.paper}"
    rounded: "{rounded.control}"
    padding: "8px 12px"
  filter-chip:
    textColor: "{colors.paper-secondary}"
    rounded: "{rounded.control}"
    padding: "0 12px"
    height: "32px"
  filter-chip-current:
    textColor: "{colors.vu-amber}"
  panel:
    backgroundColor: "{colors.graphite-surface}"
    rounded: "{rounded.panel}"
  nav-item:
    textColor: "{colors.paper-secondary}"
    rounded: "{rounded.control}"
    padding: "0 10px"
    height: "36px"
  nav-item-current:
    backgroundColor: "{colors.graphite-surface}"
    textColor: "{colors.paper}"
  tab:
    textColor: "{colors.paper-muted}"
    typography: "{typography.tab}"
  tab-current:
    textColor: "{colors.paper}"
  avatar:
    textColor: "{colors.graphite-ground}"
    rounded: "{rounded.full}"
    size: "24px"
---

# Design System: Parley

## Overview

**Creative North Star: "The Track Sheet"**

Parley records every speaker on their own track, so the dashboard reads like the sheet an engineer keeps beside a multitrack session. A meeting is a set of lanes on one time ruler. Each person has a grease-pencil colour, and every time is a tape-counter figure in tabular numerals. The admin arrives after a voice call, often in a dark room, to find who said what, tick off actions and ask a follow-up. The page should feel like a tool on a desk: warm, exact and quiet.

The ground is warm graphite instead of neutral charcoal. One VU-meter amber carries every interactive signal. Labels are set in a condensed face like the scribble strip under a fader. Depth comes from three tonal steps of graphite and 1px rules, never from shadows. The design rejects the category default of cool grey plus one blue accent, airy card grids, and decorative chrome.

**Key Characteristics:**
- Warm graphite ground with three tonal layers: rail, ground, surface.
- One interactive accent (VU amber), with dark text on amber fills.
- Six person colours that mark a lane, dot or avatar only.
- Barlow for running text and controls, Barlow Condensed 600 for labels.
- Tabular figures everywhere; times read like a tape counter.
- Flat: no shadows, no gradients, motion only where state changes.

## Colors

A warm, low-light palette: brown-black graphite, cream paper text, one amber signal, and a muted set of pencil colours for people.

### Primary
- **VU Amber** (#f0a640): the only interactive accent. Primary button fill, current filter chip, current tab underline, focus ring, caret, checked checkbox, current nav icon, progress fill, hover colour of timecodes. Text on an amber fill is **On Amber** (#161412), 8.95:1.

### Neutral
- **Graphite Ground** (#161412): page background and sticky top bar.
- **Graphite Rail** (#110f0e): the deepest step. Sidebar, input wells, empty stem lanes, chart tracks.
- **Graphite Surface** (#1e1b18): the one raised step. Panels, default buttons, popover menus, current nav item.
- **Graphite Hover** (#282420): hover fill for rows, menu items, nav items and buttons.
- **Rule** (#36312b): 1px dividers and panel borders. Decorative only (1.43:1); never the only edge of a control.
- **Control Edge** (#746b60): borders of buttons, inputs, checkboxes and menus, tick marks, scrollbar thumb. 3.51:1 on ground, enough for a non-text edge.
- **Paper** (#efe9df): primary text, 15.2:1 on ground.
- **Paper Secondary** (#b3aa9c): supporting text, nav labels, row metadata, 8.0:1.
- **Paper Muted** (#958c7f): placeholders, timestamps, column heads, captions. 5.54:1 on ground and 4.65:1 on hover, so it stays AA on every graphite step.

### Status
- **Record Red** (#e5484d): recording dots and the live pulse, danger-button edges and hover tint. 4.69:1 on ground: use it for marks and borders. Never set body text in it.

### Person colours
- **Pencil Brick** (#d9776b), **Pencil Sage** (#7fa7a0), **Pencil Lilac** (#a58fd0), **Pencil Ochre** (#d2b25c), **Pencil Moss** (#8fb46a), **Pencil Cobalt** (#6f9fd8). The server picks one per name (`person_color`), so a person keeps their colour on every page. Dark initials sit on each at 5.9:1 or better.
- Known limit: six colours hashed by name means two people can share a colour, even in a small team. The printed name always tells them apart; never rely on colour alone.

### Named Rules
**The One Signal Rule.** VU Amber means "you can act here" or "this is current". If an element is amber, it is interactive or selected. Nothing decorative is amber.

**The Pencil Rule.** A person's colour appears only on their stem lane, talk share, dot or avatar. Never on text, borders, backgrounds of rows, or charts unrelated to that person.

**The Closed Palette Rule.** `app.css` resets `--color-*`, so only the tokens above exist. A stray Tailwind palette class such as `text-blue-500` builds to nothing. Add a token in `crates/web-api/styles/app.css` before you use a new colour.

## Typography

**Body Font:** Barlow (Regular 400, Medium 500, SemiBold 600), falling back to `ui-sans-serif, system-ui, sans-serif`. Plain and slightly technical; it keeps dense rows readable at 14px.
**Label Font:** Barlow Condensed SemiBold 600, falling back to Barlow. The scribble strip: page and section titles, tabs, speaker names, column heads, big counters.

Both fonts ship as subset WOFF2 files in `crates/web-api/assets/`. The body sets `font-variant-numeric: tabular-nums`, so every figure aligns in columns by default.

### Hierarchy
- **Counter** (Condensed 600, 44px/44px, tabular): the elapsed-time readout of a live recording. One per page at most.
- **Headline** (Condensed 600, 30px/36px, -0.005em, balanced wrap): `.page-title`, for a meeting's own title, the signed-out pages, and the four stat figures on Analytics.
- **Toolbar title** (Condensed 600, 22px/28px, one line): `.toolbar-title`, the page name in the sticky top bar.
- **Title** (Condensed 600, 18px/24px, 0.005em): `.section-title` for panel and section heads.
- **Tab** (Condensed 600, 17px/24px): meeting Notes and Transcript tabs, settings section tabs.
- **Speaker** (Condensed 600, 15px/20px, `.speaker`): speaker names in stem lanes, transcript lines and search hits, plus the recording banner.
- **Column head** (Condensed 600, 13px/18px, Paper Muted, `.column-head`): table and strip column labels such as "Speaker", and small labels such as "404".
- **Reading** (Barlow 400, 16px/26px, `text-reading`): the meeting summary paragraph, the one place built for continuous reading.
- **Lead** (Barlow 400, 15px/24px, `text-lead`): list text a reader scans line by line: note points, decisions, transcript lines, meeting row titles.
- **Body** (Barlow 400 or 500, 14px/20px): everything else. Medium 500 marks names, links and control labels.
- **Meta** (Barlow 400, 13px/18px, tabular, `text-meta`): row metadata, timecodes, owners, status chips.
- **Caption** (Barlow 400, 12px/16px, `text-xs`): ruler tick labels, durations such as "5m · 38%", the role under a user name.

Counter (`.counter`), Headline (`.page-title`), Title (`.section-title`) and Tab (`.tab`) are component classes in `app.css`. Never write an arbitrary `text-[Npx]` for a role that has a class or token.

### Named Rules
**The Sentence Case Rule.** Every label is sentence case. No uppercase, no letter-spaced small caps; the condensed face already sets labels apart.

**The Tape Counter Rule.** Times, durations and counts use tabular figures and a fixed format (`mm:ss`, `h:mm:ss`). Timestamps that link to the transcript use `.timecode`: Paper Muted with a dotted underline, amber on hover.

## Layout

Dense and grid-aligned. The shell is a CSS grid: a 232px sticky sidebar plus a fluid column at 768px (`48rem`) and wider. Below 768px the same sidebar becomes a popover opened by the Menu button, so there is one navigation tree. The top bar is sticky, at least 52px tall, and holds the page name on the left and the global transcript search (288px) on the right. A page never repeats its name below the bar. A meeting has its own title, so its bar shows "Meetings / #channel" instead. Below 768px the search field becomes a search icon.

Main content is left-aligned with a 1536px maximum, so its edge always meets the top bar's title. It is padded 16px at the sides and 20px vertically, rising to 32px and 24px from 640px. A meeting caps at 1280px; its notes column (up to 76ch) and side rail split at a 1280px viewport, with the rail at `clamp(340px, 38%, 30rem)` and a 40px gutter. Settings puts a 192px section list beside a 768px column from 1024px. Narrow forms cap their width with `max-w-sm` to `max-w-xl`.

Spacing follows Tailwind's 4px grid. The working steps are 8px (most gaps), 12px, 16px (panel padding), 24px (between sections) and 32px (major blocks). Breakpoints in use: `sm` 640px, `md` 768px, `lg` 1024px, `xl` 1280px. Content wraps with `overflow-wrap: anywhere` so long Discord names never break the grid.

## Elevation & Depth

Flat. There are no `box-shadow` values anywhere in the templates or styles. Depth is tonal: Graphite Rail sits below Graphite Ground, and Graphite Surface sits one step above. Edges come from 1px Rule or Control Edge borders. Popover menus use Graphite Surface with a Control Edge border, not a shadow.

### Named Rules
**The One Raise Rule.** A `.panel` is the only raised surface. Never put a panel inside a panel; group inside a panel with Rule dividers or spacing instead.

## Shapes

Small, quiet radii in three named steps: **mark** (3px) for checkboxes, menu items, the server initial and stem blocks; **control** (6px) for buttons, inputs, chips, nav items and menus; **panel** (8px) for panels. **full** is for avatars, dots and progress bars only. Borders are always 1px, except the 2px amber underline of the current tab and the 2px focus outline.

## Components

### Buttons
Compact and solid, like hardware switches. `.btn` is 32px tall, padded 14px, Barlow 500, with a Control Edge border on Graphite Surface. Hover lifts the border to Paper Secondary and the fill to Graphite Hover; active presses to Rule. Disabled is 50% opacity with a not-allowed cursor.
- **Primary** (`.btn-primary`): VU Amber fill and border, On Amber text, weight 600. Hover mixes 15% white in; active mixes 15% black in. One primary per view.
- **Danger** (`.btn-danger`): default fill with a red-tinted edge. Hover turns the edge Record Red and tints the fill 14% red. Use it for Delete, Remove, Restore default and every other action that throws data away; put irreversible ones behind a confirm step.
- **Quiet** (`.btn-quiet`): no edge or fill until hovered, Paper Secondary text. For secondary actions in headers and dense rows (Export, Merge, Delete in the meeting header; row icon actions). An open disclosure marks its trigger with `aria-current`. Combine with `.btn-danger` for a quiet destructive action that hovers red.
- One primary per view. A button that only opens a form is a plain `.btn`; the commit button inside the open form may be primary.
- Colour transitions run 150ms, only under `prefers-reduced-motion: no-preference`.

### Inputs and selects
`.input` is a recessed well: 36px tall, padded 12px, Graphite Rail fill, Control Edge border. Hover raises the border to Paper Secondary; focus turns it VU Amber. `select.input` draws its own chevron in Paper Secondary. Labels use `.field-label` (Barlow 500, 6px below). Placeholders are Paper Muted.

### Checkboxes
Native checkboxes are redrawn: 16px, mark radius, Graphite Rail with a Control Edge border. Checked fills VU Amber with a dark tick. Radios keep native rendering with `accent-color` amber.

### Alerts and status messages
The `alert` macro in `crates/web-api/templates/ui.html`: a Record Red 55% edge, an 8% red tint, a Record Red warning icon, and the message in Paper. The `status` macro prints success in Paper Secondary. After an htmx swap, pass `focus = true` so focus moves to the result. Put the message next to the control that caused it, never at the far end of the page.

### Empty states
The `empty` macro in `ui.html`: a panel with a Title and a Paper Secondary sentence that says what to do next, plus at most one action.

### Filter chips
The `filter_chip` macro in `crates/web-api/templates/ui.html`: 32px, control radius, Barlow 500. Idle is a Control Edge border with Paper Secondary text. Current is a 70% amber border, 12% amber fill and amber text, marked with `aria-current`.

### Panels
`.panel`: Graphite Surface, 1px Rule border, 8px radius. Avatars inside a panel ring themselves in the surface colour (`--avatar-ring`).

### Navigation
Sidebar items are 36px rows with an 18px Lucide line icon (1.75 stroke, from `crates/web-api/templates/icons.html`), Paper Secondary label, and Graphite Hover on hover. The current page gets Graphite Surface, a Rule border, Paper text and an amber icon. The Live item carries a recording dot. The server switcher and user menu open anchored popovers. An "Update available" notice sits above the user row with an amber 40% border and 10% fill.

### Tabs
The `tab` macro in `ui.html` (class `.tab`). Text tabs on a shared Rule baseline: Tab type in Paper Muted. On narrow screens the tab row stays one line and scrolls sideways (`.scroll-x`), so the baseline never breaks; an edge fades while more tabs hide behind it. Channel and assignee filters scroll the same way. From 1024px the Settings sections become a side list (`.section-nav`) in two groups, "This server" and "This install". Hover turns Paper; current turns Paper with a 2px VU Amber underline. They are links with `aria-current="page"`, not ARIA tabs.

### People marks
From `crates/web-api/templates/people.html`. The **avatar** is a 24px circle (20px with 9px initials in stem lanes and other dense rows) in the person's colour with dark semibold initials and a 2px ring in the colour behind it; groups sit side by side with a 4px gap so every initial stays readable. The **talk share** is a 6px bar under a meeting row's avatars, one segment per speaker, longest first. The **dot** is an 8px circle before a name. All three are `aria-hidden`; the name itself is always printed.

### Stems strip (signature)
The meeting's talk-time chart, in `crates/web-api/templates/meeting/_stems.html`. A panel holds a time ruler (Control Edge ticks, caption labels) over one lane per speaker. Each lane shows an avatar, the speaker name in Speaker type, and a caption such as "5m · 38%". To the right is a 20px Graphite Rail track with blocks in the person's colour at 85% opacity, 100% on hover. Each block links to that line of the transcript. In a narrow panel, lanes stack and every second tick label hides. The strip names every speaker, so the meeting header lists attendees only when there is no strip; people who never spoke follow it as "Also present".

### Status dots
The `status_dot` macro in `ui.html`: an 8px dot, filled Paper Secondary when a thing is set, outlined Control Edge when not. Never amber.

### Live indicator
Record Red 8 to 10px dots. A recording in progress adds a `motion-safe` ping ring and a ticking elapsed time in Counter or Speaker type.

### Progress
`.download-progress`: an 8px full-radius bar, Control Edge track, VU Amber fill. The indeterminate state sweeps in 1.5s, slowed to 10s under reduced motion.

## Do's and Don'ts

### Do:
- **Do** use `.btn`, `.btn-primary`, `.btn-danger`, `.input`, `.panel`, `.page-title`, `.section-title`, `.field-label` and the `filter_chip` macro instead of restyling controls with utilities.
- **Do** keep VU Amber (#f0a640) for interactive or current state only, with On Amber (#161412) text on amber fills.
- **Do** print a person's name next to every avatar or dot; the colour is a mark, not a label.
- **Do** use Paper Muted (#958c7f) as the lightest text colour; it is the floor that keeps AA on every graphite step.
- **Do** keep every time in tabular figures, and link transcript timestamps with `.timecode`.
- **Do** run `scripts/dashboard-assets.sh css` after any class change in `crates/web-api/templates/`; CI fails on a stale `app.css`.
- **Do** gate motion behind `motion-safe` or `prefers-reduced-motion: no-preference`.

### Don't:
- **Don't** add `box-shadow`, gradients or glows; depth comes from the three graphite steps and 1px borders.
- **Don't** put a `.panel` inside a `.panel`.
- **Don't** colour text, row backgrounds or borders with a person colour.
- **Don't** use Record Red (#e5484d) for body text or as a second accent; it marks recording and danger only.
- **Don't** introduce a Tailwind palette colour or a new radius; add a token to `crates/web-api/styles/app.css` first.
- **Don't** use uppercase or letter-spaced labels.
- **Don't** write arbitrary `text-[Npx]` sizes; use the role classes and tokens in Typography.
- **Don't** use Rule (#36312b) as the only edge of an interactive control; controls take Control Edge (#746b60).
