import { useEffect, useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import { api } from '../api.js';
import { useGuild } from '../GuildContext.jsx';
import { Page, PageHead } from '../components/Page.jsx';
import { Avatar, Icon, Empty } from '../components/ui.jsx';
import { useDismissable } from '../hooks/useDismissable.js';
import { fmtDateShort } from '../lib/format.js';

const ALL = 'all';
const UNASSIGNED = 'unassigned';

// One key per person: their Discord user id, or the free-text name when the
// summarizer's name matched nobody.
const personKey = (a) => a.userId ?? `name:${a.name.toLowerCase()}`;

function errorText(e) {
  return e?.status === 403 ? 'Only admins can edit action items.' : (e?.message || 'Could not update the action item.');
}

function AssigneeChips({ assignees }) {
  if (assignees.length === 0) return <span className="chip text-muted">Unassigned</span>;
  return assignees.map((a) => (
    <span key={personKey(a)} className="inline-flex items-center gap-1.5 chip" title={a.userId ? undefined : 'Not linked to a Discord member'}>
      <Avatar name={a.name} size={15} />{a.name}{!a.userId && <span className="text-faint">?</span>}
    </span>
  ));
}

/* Popover listing everyone who has attended a meeting, plus any unlinked
   names already on the item, as a checklist. Saves on Save. The row owns
   outside-click dismissal, so the Reassign button can close it too. */
function ReassignMenu({ todo, people, onSave, onClose }) {
  const unlinked = todo.assignees.filter((a) => !a.userId);
  const [picked, setPicked] = useState(() => new Set(todo.assignees.map(personKey)));
  const options = [...people.map((p) => ({ userId: p.userId, name: p.name })), ...unlinked];

  function toggle(key) {
    setPicked((s) => { const n = new Set(s); n.has(key) ? n.delete(key) : n.add(key); return n; });
  }
  function save() {
    const chosen = options.filter((o) => picked.has(personKey(o)))
      .map((o) => (o.userId ? { userId: o.userId } : { name: o.name }));
    onSave(chosen);
  }

  return (
    <div role="dialog" aria-label="Reassign action item"
      className="absolute right-0 top-full mt-1.5 w-64 card shadow-lg p-2 z-20 animate-fade-in">
      <p className="text-xs font-semibold text-muted px-2 pt-1 pb-2">Assign to</p>
      <div className="max-h-64 overflow-y-auto space-y-0.5">
        {options.length === 0 && <p className="text-xs text-muted px-2 py-1.5">Nobody has attended a meeting yet.</p>}
        {options.map((o) => (
          <label key={personKey(o)} className="flex items-center gap-2 px-2 py-1.5 rounded-md hover:bg-surface-2 cursor-pointer text-sm">
            <input type="checkbox" className="pcheck h-4 w-4" checked={picked.has(personKey(o))} onChange={() => toggle(personKey(o))} />
            <Avatar name={o.name} size={18} />
            <span className="text-ink truncate">{o.name}</span>
            {!o.userId && <span className="text-[11px] text-faint ml-auto shrink-0">not linked</span>}
          </label>
        ))}
      </div>
      <div className="flex items-center justify-end gap-2 mt-2 pt-2 border-t border-border">
        <button onClick={onClose} className="btn btn-ghost !py-1.5">Cancel</button>
        <button onClick={save} className="btn btn-primary !py-1.5">Save</button>
      </div>
    </div>
  );
}

function TodoRow({ todo, people, mergeMode, selected, onSelect, onUpdate, onDelete }) {
  const [busy, setBusy] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(todo.task);
  const [reassigning, setReassigning] = useState(false);
  // Covers the row's buttons and the popover: pressing Reassign again is
  // inside, so it toggles closed instead of dismiss-then-reopen.
  const actionsRef = useDismissable(reassigning, () => setReassigning(false));
  const done = Boolean(todo.done);

  async function run(fn) {
    if (busy) return;
    setBusy(true);
    try { await fn(); } finally { setBusy(false); }
  }
  const saveText = () => run(async () => {
    const t = draft.trim();
    if (!t || t === todo.task) { setEditing(false); setDraft(todo.task); return; }
    if (await onUpdate(todo, { task: t })) setEditing(false);
  });

  if (mergeMode) {
    return (
      <li>
        <label className={`flex items-start gap-3 px-4 py-3 cursor-pointer transition-colors ${selected ? 'bg-primary-soft' : 'hover:bg-surface-2'}`}>
          <input type="checkbox" checked={selected} onChange={() => onSelect(todo.id)} className="pcheck mt-0.5" aria-label={`Select ${todo.task}`} />
          <div className="min-w-0 flex-1">
            <span className={`text-[14px] leading-relaxed block ${done ? 'line-through text-muted' : 'text-ink'}`}>{todo.task}</span>
            <div className="flex items-center gap-2 mt-1 flex-wrap"><AssigneeChips assignees={todo.assignees} /></div>
          </div>
        </label>
      </li>
    );
  }

  return (
    <li className="flex items-start gap-3 px-4 py-3 hover:bg-surface-2 transition-colors group">
      <input type="checkbox" checked={done} disabled={busy}
        onChange={() => run(() => onUpdate(todo, { done: !done }))}
        className="pcheck mt-0.5" aria-label={todo.task} />
      <div className="min-w-0 flex-1">
        {editing ? (
          <form onSubmit={(e) => { e.preventDefault(); saveText(); }} className="flex gap-2">
            <input autoFocus value={draft} onChange={(e) => setDraft(e.target.value)} disabled={busy}
              onKeyDown={(e) => { if (e.key === 'Escape') { setEditing(false); setDraft(todo.task); } }}
              aria-label="Action item text" className="input flex-1 !py-1.5 text-[14px]" />
            <button type="submit" disabled={busy || !draft.trim()} className="btn btn-primary !py-1.5">Save</button>
            <button type="button" onClick={() => { setEditing(false); setDraft(todo.task); }} className="btn btn-ghost !py-1.5">Cancel</button>
          </form>
        ) : (
          <span className={`text-[14px] leading-relaxed block ${done ? 'line-through text-muted' : 'text-ink'}`}>{todo.task}</span>
        )}
        <div className="flex items-center gap-2 mt-1 flex-wrap">
          <AssigneeChips assignees={todo.assignees} />
          <span className="text-faint text-xs">·</span>
          <Link to={`/meetings/${todo.meeting_id}#action-items`} className="text-xs text-muted hover:text-primary no-underline inline-flex items-center gap-1 min-w-0">
            <Icon.Doc width={12} height={12} className="shrink-0" />
            <span className="truncate max-w-[260px]">{todo.meeting_title ? `${todo.meeting_title} · ` : ''}{fmtDateShort(todo.created_at)}</span>
          </Link>
        </div>
      </div>
      {!editing && (
        <div ref={actionsRef} className="relative flex items-center gap-0.5 shrink-0 opacity-60 group-hover:opacity-100 focus-within:opacity-100 transition-opacity">
          <button onClick={() => { setDraft(todo.task); setEditing(true); }} disabled={busy} title="Edit text" aria-label="Edit text"
            className="h-8 w-8 grid place-items-center rounded-sm text-muted hover:text-ink hover:bg-surface-3"><Icon.Pencil width={15} height={15} /></button>
          <button onClick={() => setReassigning((v) => !v)} disabled={busy} title="Reassign" aria-label="Reassign"
            aria-haspopup="dialog" aria-expanded={reassigning}
            className="h-8 w-8 grid place-items-center rounded-sm text-muted hover:text-ink hover:bg-surface-3"><Icon.Users width={15} height={15} /></button>
          <button onClick={() => run(() => onDelete(todo))} disabled={busy} title="Delete" aria-label="Delete"
            className="h-8 w-8 grid place-items-center rounded-sm text-muted hover:text-error hover:bg-error-soft"><Icon.Trash width={15} height={15} /></button>
          {reassigning && (
            <ReassignMenu todo={todo} people={people} onClose={() => setReassigning(false)}
              onSave={(assignees) => run(async () => { if (await onUpdate(todo, { assignees })) setReassigning(false); })} />
          )}
        </div>
      )}
    </li>
  );
}

function Skeleton() {
  return (
    <div className="card p-1">
      {Array.from({ length: 7 }).map((_, i) => <div key={i} className="h-14 skeleton m-2 rounded-md" />)}
    </div>
  );
}

export default function ActionItems() {
  const { guildId } = useGuild();
  const [todos, setTodos] = useState([]);
  const [people, setPeople] = useState([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState(null);
  const [person, setPerson] = useState(ALL);
  const [showDone, setShowDone] = useState(false);
  const [version, setVersion] = useState(0);
  const [actionErr, setActionErr] = useState(null);
  const [undo, setUndo] = useState(null); // the todo just deleted
  const [mergeMode, setMergeMode] = useState(false);
  const [selected, setSelected] = useState(() => new Set());
  const [merging, setMerging] = useState(false);

  useEffect(() => { setPerson(ALL); setShowDone(false); setMergeMode(false); setUndo(null); }, [guildId]);

  useEffect(() => {
    if (!guildId) { setTodos([]); return; }
    let stale = false;
    setLoading(true); setError(null);
    Promise.all([api.todos(guildId, showDone ? {} : { open: true }), api.people(guildId)])
      .then(([rows, ppl]) => {
        if (stale) return;
        setTodos(Array.isArray(rows) ? rows : []);
        setPeople(Array.isArray(ppl) ? ppl : []);
        setLoading(false);
      })
      .catch((e) => { if (!stale) { setError(e?.message || 'Failed to load'); setLoading(false); } });
    return () => { stale = true; };
  }, [guildId, showDone, version]);

  // Returns true on success so a row can close its editor.
  async function update(todo, patch) {
    try {
      const { todo: next } = await api.updateTodo(todo.id, patch);
      setActionErr(null);
      // A completed item leaves the open-only view.
      setTodos((ts) => (!showDone && next.done ? ts.filter((t) => t.id !== next.id) : ts.map((t) => (t.id === next.id ? next : t))));
      return true;
    } catch (e) { setActionErr(errorText(e)); return false; }
  }

  async function remove(todo) {
    try {
      await api.deleteTodo(todo.id);
      setActionErr(null);
      setTodos((ts) => ts.filter((t) => t.id !== todo.id));
      setUndo(todo);
    } catch (e) { setActionErr(errorText(e)); }
  }

  async function restore() {
    const todo = undo;
    setUndo(null);
    try { await api.restoreTodo(todo.id); setVersion((v) => v + 1); }
    catch (e) { setActionErr(errorText(e)); }
  }

  async function mergeSelected() {
    setMerging(true);
    try {
      await api.mergeTodos([...selected]);
      setActionErr(null);
      setMergeMode(false); setSelected(new Set());
      setVersion((v) => v + 1);
    } catch (e) { setActionErr(errorText(e)); }
    finally { setMerging(false); }
  }

  function toggleSelected(id) {
    setSelected((s) => { const n = new Set(s); n.has(id) ? n.delete(id) : n.add(id); return n; });
  }

  // Filter chips: one per person on a visible item, with counts.
  const chips = useMemo(() => {
    const by = new Map();
    let unassigned = 0;
    for (const t of todos) {
      if (t.assignees.length === 0) unassigned += 1;
      for (const a of t.assignees) {
        const k = personKey(a);
        const cur = by.get(k) || { key: k, name: a.name, linked: !!a.userId, count: 0 };
        cur.count += 1;
        by.set(k, cur);
      }
    }
    return { people: [...by.values()].sort((a, b) => a.name.localeCompare(b.name)), unassigned };
  }, [todos]);

  const visible = useMemo(() => todos.filter((t) => {
    if (person === ALL) return true;
    if (person === UNASSIGNED) return t.assignees.length === 0;
    return t.assignees.some((a) => personKey(a) === person);
  }), [todos, person]);

  if (!guildId) return <Page><Empty icon={Icon.CheckSquare} title="No server selected" /></Page>;

  const openCount = todos.filter((t) => !t.done).length;

  return (
    <Page max="900px">
      <PageHead
        title="Action items"
        subtitle={`${openCount} open across ${chips.people.length} ${chips.people.length === 1 ? 'person' : 'people'}`}
        actions={
          <div className="flex items-center gap-3">
            <label className="flex items-center gap-2 text-sm text-muted cursor-pointer select-none">
              <input type="checkbox" checked={showDone} onChange={(e) => setShowDone(e.target.checked)} className="pcheck h-4 w-4" />
              Show completed
            </label>
            <button onClick={() => { setMergeMode((m) => !m); setSelected(new Set()); }}
              className={`btn ${mergeMode ? 'btn-primary' : 'btn-ghost'} !py-1.5`} aria-pressed={mergeMode}>
              <Icon.Merge width={15} height={15} /> Merge duplicates
            </button>
          </div>
        }
      />

      {actionErr && (
        <p role="alert" className="text-xs text-error bg-error-soft rounded-sm px-3 py-2 mb-4">{actionErr}</p>
      )}
      {undo && (
        <div role="status" className="flex items-center justify-between gap-3 text-sm bg-surface-2 border border-border rounded-sm px-3 py-2 mb-4">
          <span className="text-ink-2 truncate">Deleted “{undo.task}”</span>
          <div className="flex items-center gap-1 shrink-0">
            <button onClick={restore} className="btn btn-ghost !py-1">Undo</button>
            <button onClick={() => setUndo(null)} aria-label="Dismiss" className="h-7 w-7 grid place-items-center text-muted hover:text-ink">×</button>
          </div>
        </div>
      )}
      {mergeMode && (
        <div className="sticky top-0 z-10 flex items-center justify-between gap-3 text-sm card px-3 py-2 mb-4">
          <span className="text-ink-2">
            {selected.size < 2 ? 'Select the items that say the same thing.' : `${selected.size} selected. The oldest keeps its text and gains every assignee.`}
          </span>
          <div className="flex items-center gap-2 shrink-0">
            <button onClick={() => { setMergeMode(false); setSelected(new Set()); }} className="btn btn-ghost !py-1.5">Cancel</button>
            <button onClick={mergeSelected} disabled={selected.size < 2 || merging} className="btn btn-primary !py-1.5">
              {merging ? 'Merging…' : `Merge ${selected.size >= 2 ? selected.size : ''}`.trim()}
            </button>
          </div>
        </div>
      )}

      <div className="flex items-center gap-2 mb-5 flex-wrap">
        <button onClick={() => setPerson(ALL)} className={`chip ${person === ALL ? '!bg-primary-soft !text-ink' : ''}`}>
          Everyone <span className="text-faint">{todos.length}</span>
        </button>
        {chips.people.map((p) => (
          <button key={p.key} onClick={() => setPerson(p.key)} className={`chip ${person === p.key ? '!bg-primary-soft !text-ink' : ''}`}
            title={p.linked ? undefined : 'Not linked to a Discord member'}>
            <Avatar name={p.name} size={15} />{p.name}{!p.linked && <span className="text-faint">?</span>} <span className="text-faint">{p.count}</span>
          </button>
        ))}
        {chips.unassigned > 0 && (
          <button onClick={() => setPerson(UNASSIGNED)} className={`chip ${person === UNASSIGNED ? '!bg-primary-soft !text-ink' : ''}`}>
            Unassigned <span className="text-faint">{chips.unassigned}</span>
          </button>
        )}
      </div>

      {loading ? <Skeleton />
        : error ? <Empty icon={Icon.CheckSquare} title="Couldn't load action items" body={error} />
        : visible.length === 0 ? (
          <div className="card"><Empty icon={Icon.Check} title={showDone ? 'No action items' : 'All caught up'} body={showDone ? 'Action items appear here once meetings are summarized.' : 'No open tasks in this view.'} /></div>
        ) : (
          <ul className="card p-1 divide-y divide-border">
            {visible.map((t) => (
              <TodoRow key={t.id} todo={t} people={people} mergeMode={mergeMode} selected={selected.has(t.id)}
                onSelect={toggleSelected} onUpdate={update} onDelete={remove} />
            ))}
          </ul>
        )}
    </Page>
  );
}
