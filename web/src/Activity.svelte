<script>
  import { resource } from './api.svelte.js';
  import { ago, fmtDay, paint, shift, today } from './util.js';
  import { activity } from './data.js';
  import Async from './Async.svelte';
  import Icon from './Icon.svelte';
  import Mark from './Mark.svelte';
  import { locale, t } from './i18n.js';

  /** The student's activity list. `limit` cuts it for the start page, which links to the whole list. */
  let { login, limit = Infinity } = $props();
  const list = resource(() => activity(login), () => `activity/${login}`);
  /** An entry carries the icon of the view it leads to, the same one the navigation shows. */
  const ICONS = { oceny: 'star', zachowanie: 'smile', frekwencja: 'check', uwagi: 'note', wiadomosci: 'mail', ogloszenia: 'megaphone', zadania: 'book', terminarz: 'calendar', plan: 'clock' };
  const full = $derived(limit === Infinity);
  /** The whole list goes by day, each entry at its time; the start page's few say how long ago. */
  const days = (all) => all.reduce((out, e) => (out.at(-1)?.[0] === e.day ? out.at(-1)[1].push(e) : out.push([e.day, [e]]), out), []);
  const dayName = (d) => (d === today() ? t('Dziś') : d === shift(today(), -1) ? t('Wczoraj') : fmtDay(d));
  const clock = (unix) => new Date(unix * 1000).toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit' });
</script>

<Async r={list} empty={t('Jeszcze nic. Pojawią się tu nowe, zmienione i usunięte oceny, nieobecności, uwagi, wiadomości i terminy, gdy włączysz powiadomienia na którymkolwiek urządzeniu, np. na telefonie. Lista jest ta sama na wszystkich Twoich urządzeniach.')}>
  {#snippet children(all)}
    {#if full}
      <div class="card">
        {#each days(all) as [day, list] (day)}
          <section class="day-group">
            <h3 class="section">{dayName(day)}</h3>
            <ul class="feed">
              {#each list as e (e.key)}{@render row(e, clock(e.at))}{/each}
            </ul>
          </section>
        {/each}
      </div>
    {:else}
      <ul class="feed">
        {#each all.slice(0, limit) as e (e.key)}{@render row(e, ago(e.at))}{/each}
      </ul>
    {/if}
  {/snippet}
</Async>

<!-- What the entry is about first, then what happened to it; an edit says what it changed: the part before it struck
     out, then the part after. -->
{#snippet row(e, when)}
  <li>
    <a href="#/{e.page}">
      {#if e.grade}
        <span class="chip static {paint(e.grade.tone)}" class:final={e.grade.kind}><Mark value={e.grade.value} was={e.grade.was} /></span>
      {:else}
        <!-- Something removed: the icon of its page struck through, so it does not read as something new there. -->
        <span class="tile"><Icon name={ICONS[e.page.split('/')[0]] ?? 'pulse'} off={e.gone} size={18} /></span>
      {/if}
      <span class="grow">
        <span class="what" class:muted={e.gone}>{e.title}</span>
        {#if e.changes.length}
          <small><span class="muted">{`${e.text}: `}</span>{#each e.changes as [was, now], i (i)}{#if i}<span class="muted">{', '}</span>{/if}{#if was}<del>{was}</del>{/if}{#if was && now}<span class="muted">{' → '}</span>{/if}{now}{/each}</small>
        {:else if e.title !== e.text}<small class="muted">{[e.text, e.rest].filter(Boolean).join(' · ')}</small>{/if}
      </span>
      <time>{when}</time>
    </a>
  </li>
{/snippet}
