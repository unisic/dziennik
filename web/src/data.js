import { api, synergia, lookup, byId } from './api.svelte.js';
import { iso, fmtDate, person, plain, gradeTone, room, today, shift, mondayOf, parse, schoolYear, schoolDates } from './util.js';
import { t } from './i18n.js';

/**
 * Every grading system Synergia has. A school uses one or two and
 * refuses the rest. `ref` is the field of a grade that points into the `dict` dictionary. `short` systems grade
 * with words, shown as a two-letter chip. `whole` grades describe the pupil, not a subject.
 */
const SYSTEMS = [
  { path: 'Grades', ref: 'Category', dict: 'Grades/Categories', comments: 'Grades/Comments', averages: 'Grades/Averages' },
  { path: 'PointGrades', ref: 'Category', dict: 'PointGrades/Categories', comments: 'PointGrades/Comments', averages: 'PointGrades/Averages' },
  { path: 'TextGrades', ref: 'Category', dict: 'Grades/Categories', short: true },
  { path: 'DescriptiveGrades', ref: 'Skill', dict: 'DescriptiveGrades/Skills', comments: 'DescriptiveGrades/Comments' },
  { path: 'DescriptiveTextGrades', ref: 'Skill', dict: 'DescriptiveTextGrades/Skills', short: true },
  { path: 'DescriptiveGrades/Text', ref: 'GradeGroupId', dict: 'DescriptiveGrades/Text/Categories', short: true, whole: true },
];

// When a system last came back refused or empty, by "login/path". A school rarely takes up another system, so
// such a list is asked for again only after a while. Bounded: students times the six paths above.
const idle = new Map();
const RECHECK = 15 * 60 * 1000;

/** The grade says what it is itself (seen in live answers); the category flags are the fallback. */
function final(grade, category) {
  if (grade.IsFinal || category?.IsFinal) return t('Ocena roczna');
  if (grade.IsFinalProposition || category?.IsFinalProposition) return t('Proponowana roczna');
  if (grade.IsSemester || category?.IsSemestral) return t('Ocena semestralna');
  if (grade.IsSemesterProposition || category?.IsSemestralProposition) return t('Proponowana semestralna');
  return null;
}

// Loads in flight, by login: two panels of one screen asking at once share one.
const loading = new Map();

/** The ids of new grades already opened on this device, by login. Librus keeps no read state for grades. */
export const SEEN_PREFIX = 'seen-grades/';

function seenIds(login) {
  try {
    return new Set(JSON.parse(localStorage.getItem(SEEN_PREFIX + login) ?? '[]'));
  } catch {
    return new Set();
  }
}

function saveSeen(login, ids) {
  try {
    localStorage.setItem(SEEN_PREFIX + login, JSON.stringify([...ids]));
  } catch {
    // Storage blocked or full: the dots come back on the next load, nothing else is lost.
  }
}

/**
 * The grades that are new: added in the last 7 days and not opened yet on this device. What the dot on a chip
 * and "nowe oceny" on Start count. Opened ids out of the 7 days are dropped, so the list stays a week of grades.
 */
export function unseenGrades(login, items) {
  const since = shift(today(), -7);
  const recent = items.filter((g) => g.added.slice(0, 10) > since);
  const seen = seenIds(login);
  const kept = new Set(recent.filter((g) => seen.has(g.id)).map((g) => g.id));
  if (kept.size !== seen.size) saveSeen(login, kept);
  return new Set(recent.filter((g) => !kept.has(g.id)).map((g) => g.id));
}

/** A new grade opened: no longer new, here and on Start. */
export function markGradeSeen(login, id) {
  saveSeen(login, seenIds(login).add(id));
}

/**
 * Grades of every system the school uses: { items, averages } with averages keyed like `item.subject`.
 * A grade that improves another holds it in `was`; the improved one is not an item of its own.
 * Fails only when no system answered, with the first error that is not a plain refusal.
 */
export function grades(login) {
  if (!loading.has(login)) loading.set(login, loadGrades(login).finally(() => loading.delete(login)));
  return loading.get(login);
}

async function loadGrades(login) {
  const lists = await Promise.all(
    SYSTEMS.map(async (s) => {
      const key = `${login}/${s.path}`;
      if (Date.now() - (idle.get(key) ?? 0) < RECHECK) return [];
      try {
        const list = (await synergia(login, s.path)).Grades ?? [];
        if (!list.length) idle.set(key, Date.now());
        return list;
      } catch (e) {
        if (/^http_40[34]$/.test(e.message)) idle.set(key, Date.now());
        return e;
      }
    }),
  );
  if (lists.every((l) => l instanceof Error)) throw lists.find((e) => !/^http_40[34]$/.test(e.message)) ?? lists[0];
  const soft = () => ({});
  const [subjects, users] = await Promise.all([
    lookup(login, 'Subjects').then((r) => byId(r.Subjects)),
    lookup(login, 'Users').then((r) => byId(r.Users)),
  ]);
  const items = [];
  const averages = new Map();
  await Promise.all(
    SYSTEMS.map(async (s, i) => {
      if (!lists[i].length) return;
      const [d, c, a] = await Promise.all([
        s.dict ? lookup(login, s.dict) : {},
        s.comments ? synergia(login, s.comments).catch(soft) : {},
        s.averages ? synergia(login, s.averages).catch(soft) : {},
      ]);
      const [dict, comments] = [byId(d.Categories ?? d.Skills), byId(c.Comments)];
      // One average a subject: with grades in both systems, the 1 to 6 scale's, however the answers race.
      // `points`: an average on the scale of points, not on that of the grades.
      for (const av of a.Averages ?? []) if (s.path === 'Grades' || !averages.has(String(av.Subject?.Id))) averages.set(String(av.Subject?.Id), s.path === 'PointGrades' ? { ...av, points: true } : av);
      for (const gr of lists[i]) {
        const ref = gr[s.ref];
        const category = dict.get(String(ref?.Id ?? ref));
        const full = String(gr.Map ?? gr.RealGradeValue ?? gr.Grade ?? '');
        const kind = final(gr, category);
        // A grade in percent ("85%"), in whichever system a school keeps it.
        const percent = /^(\d{1,3}(?:[.,]\d+)?)\s*%$/.exec(full.trim());
        // A semester or year grade is one line of its own and stays whole, as does a percent; the rest share a row of chips.
        const cut = s.short && full.length > 2 && !kind && !percent;
        // Points carry their maximum, so a 5 of 20 is not read as a 5 on the 1 to 6 scale beside it.
        const max = s.path === 'PointGrades' && full && category?.ValueTo != null ? `/${category.ValueTo}` : '';
        const value = cut ? full.slice(0, 2).toUpperCase() : full + max;
        const got = Number(String(gr.GradeValue ?? gr.Grade).replace(',', '.'));
        items.push({
          id: `${s.path}/${gr.Id}`,
          subject: s.whole ? 'whole' : String(gr.Subject?.Id),
          name: s.whole ? t('Oceny opisowe') : (subjects.get(String(gr.Subject?.Id))?.Name ?? t('Inne')),
          value,
          // Only the 1 to 6 scale has colours that mean something.
          tone: s.path === 'Grades' ? gradeTone(value) : 'g0',
          text: [cut ? full : '', gr.Phrase].map(plain).filter(Boolean).join(' '),
          date: gr.Date ?? gr.AddDate,
          added: gr.AddDate ?? '',
          semester: s.whole ? 0 : Number(gr.Semester) === 2 ? 2 : 1,
          category: [category?.Name, category?.ValueTo != null && `${category.ValueFrom ?? 0}–${category.ValueTo} pkt`].filter(Boolean).join(', '),
          // What a point grade got out of what could be had, for the share the app counts; null off that system, for a
          // mark that is no number ("nb") and for a category without a maximum.
          points: s.path === 'PointGrades' && Number.isFinite(got) && category?.ValueTo > 0 ? [got, Number(category.ValueTo)] : null,
          percent: percent ? Number(percent[1].replace(',', '.')) : null,
          // null: the category does not count to the average; one that counts without a weight counts once
          weight: category?.CountToTheAverage ? (category.Weight ?? 1) : null,
          teacher: gr.AddedBy?.Id ? person(users.get(String(gr.AddedBy.Id))) : '',
          comment: (gr.Comments ?? []).map((x) => plain(comments.get(String(x.Id))?.Text)).filter(Boolean).join(' '),
          kind,
          // The other grade of an improvement: Librus puts `Improvement` on one of the two.
          link: gr.Improvement?.Id != null ? `${s.path}/${gr.Improvement.Id}` : null,
        });
      }
    }),
  );
  // The systems answer in any order; by date, a row of chips reads the same on every load.
  items.sort((p, q) => String(p.date ?? '').localeCompare(String(q.date ?? '')) || p.added.localeCompare(q.added) || p.id.localeCompare(q.id));
  // An improved grade and its improvement are one entry, as in Librus: the later of the two stays and holds what it
  // improved in `was`, oldest first (a second improvement holds both). The later one, whichever carries the link.
  const at = new Map(items.map((g, i) => [g.id, i]));
  const pairs = items.flatMap((g, i) => (at.has(g.link) && at.get(g.link) !== i ? [[Math.min(i, at.get(g.link)), Math.max(i, at.get(g.link))]] : []));
  const improved = new Set();
  for (const [old, now] of pairs.sort((p, q) => p[1] - q[1])) {
    items[now].was = [...(items[old].was ?? []), items[old]];
    improved.add(old);
  }
  return { items: items.filter((_, i) => !improved.has(i)), averages };
}

/**
 * What a substitution or a move changed, from the Org* and New* fields of the lesson: `was`, the subject and teacher it
 * replaced (struck out beside the current ones in the plan), and `text`, the rest in words.
 */
function change(l, date, users, subjects) {
  const now = [l.Subject?.Name, l.Teacher && person(l.Teacher)];
  const names = (subject, teacher) =>
    [subjects.get(String(subject?.Id))?.Name, users.has(String(teacher?.Id)) && person(users.get(String(teacher.Id)))].map((x) =>
      x && !now.includes(x) ? x : '',
    );
  const [subject, teacher] = names(l.OrgSubject, l.OrgTeacher);
  const next = names(l.NewSubject, l.NewTeacher).filter(Boolean).join(', ');
  const text = [
    next && t('zmiana na: {next}', { next }),
    l.OrgDate && l.OrgDate !== date && t('przeniesiona z {date}', { date: fmtDate(l.OrgDate) }),
    l.NewDate && l.NewDate !== date && t('przeniesiona na {date}', { date: fmtDate(l.NewDate) }),
  ]
    .filter(Boolean)
    .join('\n');
  return { was: subject || teacher ? { subject, teacher } : null, text };
}

/** What a change is called (new, changed, removed) and where it shows, by the resource type of the change feed. */
const term = [t('Nowy termin'), t('Zmieniony termin'), t('Usunięty termin'), 'terminarz'];
const plan = [t('Zmiana w planie lekcji'), t('Zmiana w planie lekcji'), t('Zmiana w planie lekcji'), 'plan'];
const NEWS = {
  ...Object.fromEntries([...SYSTEMS.map((s) => s.path), 'PartialDescriptiveGrades'].map((p) => [p, [t('Nowa ocena'), t('Zmieniona ocena'), t('Usunięta ocena'), 'oceny']])),
  BehaviourGrades: [t('Nowa ocena z zachowania'), t('Zmieniona ocena z zachowania'), t('Usunięta ocena z zachowania'), 'zachowanie'],
  'BehaviourGrades/Points': [t('Nowy wpis z zachowania'), t('Zmieniony wpis z zachowania'), t('Usunięty wpis z zachowania'), 'zachowanie'],
  Attendances: [t('Nowy wpis we frekwencji'), t('Zmieniony wpis we frekwencji'), t('Usunięty wpis we frekwencji'), 'frekwencja'],
  Notes: [t('Nowa uwaga'), t('Zmieniona uwaga'), t('Usunięta uwaga'), 'uwagi'],
  Messages: [t('Nowa wiadomość'), t('Zmieniona wiadomość'), t('Usunięta wiadomość'), 'wiadomosci'],
  SchoolNotices: [t('Nowe ogłoszenie'), t('Zmienione ogłoszenie'), t('Usunięte ogłoszenie'), 'ogloszenia'],
  HomeWorkAssignments: [t('Nowe zadanie domowe'), t('Zmienione zadanie domowe'), t('Usunięte zadanie domowe'), 'zadania'],
  HomeWorks: term,
  ParentTeacherConferences: term,
  'Calendars/ClassFreeDays': term,
  'Calendars/TeacherFreeDays': term,
  'Calendars/SchoolFreeDays': term,
  'Calendars/Substitutions': plan,
  Timetables: plan,
};

/** A part of an activity entry's detail as it reads: a "2026-11-14" date as the app shows dates. */
const part = (p) => (p == null ? '' : /^\d{4}-\d{2}-\d{2}$/.test(p) ? fmtDate(p) : String(p));
/** "lekcja 3" as the server keeps it, in the app's language. */
const lesson = (s) => {
  const no = /^lekcja (\d+)$/.exec(s ?? '')?.[1];
  return no ? t('lekcja {no}', { no }) : s;
};
const span = (from, to) => (to ? `${part(from)}–${part(to)}` : from);
const MOVED = {
  odwołana: (subject) => t('Odwołana lekcja: {subject}', { subject }),
  przeniesiona: (subject) => t('Przeniesiona lekcja: {subject}', { subject }),
  zastępstwo: (subject) => t('Zastępstwo: {subject}', { subject }),
  zmieniona: (subject) => t('Zmiana lekcji: {subject}', { subject }),
};
const YEAR = { śródroczna: t('śródroczna'), roczna: t('roczna'), 'proponowana śródroczna': t('proponowana śródroczna'), 'proponowana roczna': t('proponowana roczna') };
const graded = ([value, subject, category], chip) => [[subject], [chip ? null : value, category]];
/**
 * What an entry is about (its title) and the rest of what is known of it, by kind, from the parts the server keeps
 * (watch.rs `details`, in that order). `chip` says the grade's value already shows in its chip.
 */
const SHOW = {
  ...Object.fromEntries([...SYSTEMS.map((s) => s.path), 'PartialDescriptiveGrades'].map((p) => [p, graded])),
  Attendances: ([type, subject, no, date]) => [[type, subject], [date, lesson(no)]],
  Notes: ([category, text]) => [[text], [category]],
  Messages: ([sender, subject]) => [[subject], [sender]],
  SchoolNotices: ([subject]) => [[subject], []],
  HomeWorkAssignments: ([topic, due]) => [[topic], [due && t('do {date}', { date: part(due) })]],
  HomeWorks: ([category, subject, date, no, content]) => [[category, subject], [date, lesson(no), content]],
  'Calendars/Substitutions': ([was, no, date, what, then]) => [
    [was && (MOVED[what] ?? MOVED.zmieniona)(was)],
    [date, lesson(no), then && (what === 'przeniesiona' ? t('na {date}', { date: part(then) }) : t('w zamian: {subject}', { subject: then }))],
  ],
  ParentTeacherConferences: ([name, date, time, topic]) => [[name || t('Wywiadówka')], [date, time, topic]],
  'Calendars/ClassFreeDays': ([who, from, to]) => [[who || t('Dzień wolny klasy')], [span(from, to)]],
  'Calendars/SchoolFreeDays': ([who, from, to]) => [[who || t('Dzień wolny')], [span(from, to)]],
  'Calendars/TeacherFreeDays': ([who, from, to]) => [[who && t('Nieobecność nauczyciela: {who}', { who })], [span(from, to)]],
  BehaviourGrades: ([value, year]) => [[value], [YEAR[year] ?? year]],
  'BehaviourGrades/Points': ([value, category, date]) => [[category], [value, date]],
};
const joined = (parts) => parts.map(part).filter(Boolean).join(' · ');

/**
 * What changed for the student, newest first, as the server collected it from the Librus change feed:
 * [{ key, at, day, text, title, rest, page, grade, gone, changes }]. `title` says what the entry is about ("Sprawdzian ·
 * Fizyka", the subject of a message), `text` what happened to it ("Zmieniony termin"), `rest` the other parts known of
 * it. A new or changed grade that still exists comes with its value. For an edit whose previous state the server still
 * holds, `changes` lists what the edit changed as [before, after], either one empty when the part was missing. An
 * entry the server knows nothing more of is titled by what happened.
 */
export async function activity(login) {
  const [{ entries }, marks, me] = await Promise.all([
    api(`activity/${encodeURIComponent(login)}`),
    // An improved grade's own entry in the feed still finds it: it lives in its improvement's `was`.
    grades(login).then((g) => new Map(g.items.flatMap((x) => [...(x.was ?? []), x]).map((x) => [x.id, x])), () => new Map()),
    lookup(login, 'Me'),
  ]);
  // Only an account with Mobilne Dodatki reads messages by their API id; the rest go through the website (webmail.js).
  const paid = Boolean(me.Me?.Account?.IsPremium || me.Me?.Account?.IsPremiumDemo);
  return entries.flatMap((e, i) => {
    const words = NEWS[e.kind];
    if (!words) return [];
    const [text, page] = [words[['Add', 'Edit', 'Delete'].indexOf(e.change)], words[3]];
    if (!text) return [];
    // A new message opens itself.
    const one = paid && e.kind === 'Messages' && e.change === 'Add' && /^\d+$/.test(e.resource);
    const grade = marks.get(`${e.kind}/${e.resource}`);
    const [title, rest] = e.detail && SHOW[e.kind] ? SHOW[e.kind](e.detail, Boolean(grade)).map(joined) : [grade?.name ?? '', ''];
    const changes = e.was ? (e.detail ?? []).map((p, j) => [part(e.was[j]), part(p)]).filter(([was, now]) => was !== now) : [];
    return [{
      key: `${e.at}/${i}`, at: e.at, day: iso(new Date(e.at * 1000)), text, title: title || text, rest: title ? rest : '', page: one ? `${page}/${e.resource}` : page,
      grade, gone: e.change === 'Delete', changes,
    }];
  });
}

/**
 * The day worth looking at, out of `week()` days: today while a lesson is on or still ahead, otherwise the next
 * day with lessons. Null when the rest of the week has none. The device clock decides.
 */
export function upcomingDay(days, now = new Date()) {
  const [date, time] = [iso(now), now.toTimeString().slice(0, 5)];
  const ahead = (d) => d.lessons.some((l) => !l.IsCanceled && (d.date > date || l.HourTo > time));
  return days.find((d) => d.date >= date && ahead(d)) ?? null;
}

/** One timetable week: [{ date, lessons }] sorted, each lesson with `room`, `was`, `change` and the teacher's `note` resolved. */
export async function week(login, weekStart) {
  const table = (await synergia(login, `Timetables?weekStart=${weekStart}`)).Timetable ?? {};
  const out = Object.keys(table)
    .sort()
    .map((date) => ({
      date,
      lessons: (table[date] ?? [])
        .flat()
        .filter(Boolean)
        .sort((a, b) => Number(a.LessonNo) - Number(b.LessonNo)),
    }));
  const ids = [...new Set(out.flatMap((d) => d.lessons.map((l) => l.Classroom?.Id)).filter(Boolean))];
  // Room symbols are a nicety: on failure the plan still renders without them.
  const rooms = ids.length
    ? await synergia(login, `Classrooms/${ids.join(',')}`).then(
        (r) => byId(r.Classrooms ?? [r.Classroom]),
        () => new Map(),
      )
    : new Map();
  // Names behind the Org*/New* references; most weeks have none, so the dictionaries load only when needed.
  const refs = out.some((d) => d.lessons.some((l) => l.OrgSubject || l.OrgTeacher || l.NewSubject || l.NewTeacher));
  const [users, subjects] = refs
    ? await Promise.all([lookup(login, 'Users').then((r) => byId(r.Users)), lookup(login, 'Subjects').then((r) => byId(r.Subjects))])
    : [new Map(), new Map()];
  for (const d of out) {
    for (const l of d.lessons) {
      l.room = rooms.get(String(l.Classroom?.Id))?.Symbol ?? '';
      ({ was: l.was, text: l.change } = change(l, d.date, users, subjects));
      l.note = plain(l.SubstitutionNote);
    }
  }
  return out;
}

/** Fetches records listed in the month calendar by id; a comma list may come back under either key. */
async function byIds(login, refs, path, plural, single) {
  const ids = (refs ?? []).map((x) => x.Id).join(',');
  if (!ids) return [];
  const r = await synergia(login, `${path}/${ids}`);
  return r[plural] ?? (r[single] ? [r[single]] : []);
}

/**
 * Calendar entries of one month (month is 1..12):
 * the month object lists ids, details come per type.
 * Returns [{ id, date, to, kind, title, detail, who }] sorted by date.
 */
export async function monthEvents(login, year, month) {
  const cal = (await lookup(login, 'Calendars')).Calendars?.[0];
  if (!cal) return [];
  const c = (await synergia(login, `Calendars/${cal.Id}?month=${month}&year=${year}`)).Calendar ?? {};
  const [hw, cfd, tfd, sfd, ptc, users, subjects, cats, cfdTypes] = await Promise.all([
    byIds(login, c.HomeWorks, 'HomeWorks', 'HomeWorks', 'HomeWork'),
    byIds(login, c.ClassFreeDays, 'Calendars/ClassFreeDays', 'ClassFreeDays', 'ClassFreeDay'),
    byIds(login, c.TeacherFreeDays, 'Calendars/TeacherFreeDays', 'TeacherFreeDays', 'TeacherFreeDay'),
    byIds(login, c.SchoolFreeDays, 'Calendars/SchoolFreeDays', 'SchoolFreeDays', 'SchoolFreeDay'),
    byIds(login, c.ParentTeacherConferences, 'ParentTeacherConferences', 'ParentTeacherConferences', 'ParentTeacherConference'),
    lookup(login, 'Users').then((r) => byId(r.Users)),
    lookup(login, 'Subjects').then((r) => byId(r.Subjects)),
    lookup(login, 'HomeWorks/Categories').then((r) => byId(r.Categories)),
    lookup(login, 'Calendars/ClassFreeDays/Types').then((r) => byId(r.Types)),
  ]);
  const who = (ref) => (ref?.Id ? person(users.get(String(ref.Id))) : '');
  const hours = (from, to) => (from ? `${from.slice(0, 5)}${to ? `–${to.slice(0, 5)}` : ''}` : '');
  const events = [
    ...hw.map((e) => ({
      id: `hw${e.Id}`,
      date: e.Date,
      kind: 'event',
      title: [cats.get(String(e.Category?.Id))?.Name ?? t('Wydarzenie'), subjects.get(String(e.Subject?.Id))?.Name]
        .filter(Boolean)
        .join(': '),
      // Apart, for the plan: the category on the lesson it is at, by its number or by the hour it starts.
      category: cats.get(String(e.Category?.Id))?.Name ?? t('Wydarzenie'),
      subject: subjects.get(String(e.Subject?.Id))?.Name ?? '',
      subjectId: e.Subject?.Id ? String(e.Subject.Id) : '',
      lesson: Number(e.LessonNo) || 0,
      from: e.TimeFrom?.slice(0, 5) ?? '',
      detail: plain(e.Content),
      when: e.LessonNo ? t('lekcja {no}', { no: e.LessonNo }) : hours(e.TimeFrom, e.TimeTo),
      who: who(e.CreatedBy),
    })),
    ...cfd.map((e) => ({
      id: `cfd${e.Id}`,
      date: e.DateFrom,
      to: e.DateTo,
      kind: 'free',
      title: cfdTypes.get(String(e.Type?.Id))?.Name ?? t('Dzień wolny klasy'),
      detail: plain(e.Name),
    })),
    ...sfd.map((e) => ({ id: `sfd${e.Id}`, date: e.DateFrom, to: e.DateTo, kind: 'free', title: plain(e.Name) || t('Dzień wolny') })),
    ...tfd.map((e) => ({
      id: `tfd${e.Id}`,
      date: e.DateFrom,
      to: e.DateTo,
      kind: 'teacher',
      title: t('Nieobecność nauczyciela: {who}', { who: who(e.Teacher) }),
      when: hours(e.TimeFrom, e.TimeTo),
    })),
    ...ptc.map((e) => ({
      id: `ptc${e.Id}`,
      date: e.Date,
      kind: 'meeting',
      title: plain(e.Name) || t('Wywiadówka'),
      detail: plain(e.Topic),
      when: [e.Time && e.Time !== '00:00:00' ? e.Time.slice(0, 5) : '', e.Room ? room(e.Room) : ''].filter(Boolean).join(' · '),
      who: who(e.Teacher),
    })),
  ];
  return events
    .filter((e) => e.date)
    .map((e) => ({ ...e, to: e.to && e.to !== e.date ? e.to : '' }))
    .sort((a, b) => a.date.localeCompare(b.date) || a.id.localeCompare(b.id));
}

/**
 * The rest of the school year for the calculator on the Frekwencja page (Attendance.svelte): the school days from
 * tomorrow to the class's end of year (`Classes`; the end of August when it is missing, the summer break having no
 * school days) without the school's and the class's days off from the calendar, the subjects of each weekday in the
 * timetable, and the end of the first semester when the class has one.
 */
export async function schoolPlan(login) {
  const [c, cal, s] = await Promise.all([lookup(login, 'Classes'), lookup(login, 'Calendars'), lookup(login, 'Subjects')]);
  const subjects = byId(s.Subjects);
  const from = shift(today(), 1);
  const end = c.Class?.EndSchoolYear?.slice(0, 10) ?? `${schoolYear(new Date()) + 1}-08-31`;
  // A weekday's lessons come from the first of three weeks with any that day: a break or a day off leaves it empty.
  async function weekdays() {
    const plan = {};
    for (let k = 0; k < 3 && Object.keys(plan).length < 5; k++) {
      const table = (await synergia(login, `Timetables?weekStart=${shift(mondayOf(today()), 7 * k)}`)).Timetable ?? {};
      for (const [date, slots] of Object.entries(table)) {
        const day = parse(date).getDay();
        // A lesson moved in from another slot is counted at that slot; a substitution counts as what the plan had there.
        const lessons = (slots ?? [])
          .flat()
          .filter((l) => l && !(l.IsSubstitutionClass && !l.IsCanceled && ((l.OrgDate && l.OrgDate !== date) || (l.OrgLessonNo && String(l.OrgLessonNo) !== String(l.LessonNo)))))
          .map((l) => (l.IsSubstitutionClass && l.OrgSubject?.Id ? l.OrgSubject : l.Subject))
          .map((x) => subjects.get(String(x?.Id))?.Name ?? x?.Name ?? t('Inne'));
        if (day % 6 && !plan[day] && lessons.length) plan[day] = lessons;
      }
    }
    return plan;
  }
  async function daysOff() {
    const id = cal.Calendars?.[0]?.Id;
    const months = [];
    for (let m = from.slice(0, 7); id && m <= end.slice(0, 7); m = shift(`${m}-01`, 31).slice(0, 7)) months.push(m);
    const listed = await Promise.all(months.map((m) => synergia(login, `Calendars/${id}?month=${Number(m.slice(5))}&year=${m.slice(0, 4)}`)));
    // A day off over two months is listed in both.
    const refs = (kind) => [...new Map(listed.flatMap((r) => r.Calendar?.[kind] ?? []).map((x) => [x.Id, x])).values()];
    const free = await Promise.all([
      byIds(login, refs('SchoolFreeDays'), 'Calendars/SchoolFreeDays', 'SchoolFreeDays', 'SchoolFreeDay'),
      byIds(login, refs('ClassFreeDays'), 'Calendars/ClassFreeDays', 'ClassFreeDays', 'ClassFreeDay'),
    ]);
    const off = new Set();
    for (const f of free.flat()) {
      const [a, b] = [f.DateFrom?.slice(0, 10), (f.DateTo ?? f.DateFrom)?.slice(0, 10)];
      if (a && b) for (const d of schoolDates(a > from ? a : from, b < end ? b : end)) off.add(d);
    }
    return off;
  }
  const [plan, off] = await Promise.all([weekdays(), daysOff()]);
  return { half: c.Class?.EndFirstSemester?.slice(0, 10) ?? null, plan, dates: schoolDates(from, end).filter((d) => !off.has(d)) };
}
