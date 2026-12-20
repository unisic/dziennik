<script>
  import { resource } from './api.svelte.js';
  import { ago, paint } from './util.js';
  import { activity } from './data.js';
  import Async from './Async.svelte';
  import Icon from './Icon.svelte';
  import Mark from './Mark.svelte';
  import { t } from './i18n.js';

  /** The student's activity list. `limit` cuts it for the start page, which links to the whole list. */
  let { login, limit = Infinity } = $props();
  const list = resource(() => activity(login), () => `activity/${login}`);
  /** An entry carries the icon of the view it leads to, the same one the navigation shows. */
  const ICONS = { oceny: 'star', zachowanie: 'smile', frekwencja: 'check', uwagi: 'note', wiadomosci: 'mail', ogloszenia: 'megaphone', zadania: 'book', terminarz: 'calendar', plan: 'clock' };
</script>

<Async r={list} empty={t('Jeszcze nic. Pojawią się tu nowe, zmienione i usunięte oceny, nieobecności, uwagi, wiadomości i terminy, gdy włączysz powiadomienia na którymkolwiek urządzeniu, np. na telefonie. Lista jest ta sama na wszystkich Twoich urządzeniach.')}>
  {#snippet children(all)}
    <ul class="feed" class:card={limit === Infinity}>
      {#each all.slice(0, limit) as e (e.key)}
        <li>
          <a href="#/{e.page}">
            {#if e.grade}
              <span class="chip static {paint(e.grade.tone)}" class:final={e.grade.kind}><Mark value={e.grade.value} was={e.grade.was} /></span>
            {:else}
              <!-- Something removed: the icon of its page struck through, so it does not read as something new there. -->
              <span class="tile"><Icon name={ICONS[e.page.split('/')[0]] ?? 'pulse'} off={e.gone} size={18} /></span>
            {/if}
            <!-- An edit says what it changed, one part a line: the part before it struck out, then the part after. -->
            <span class="grow">{e.text}{#if e.grade}<small class="muted">{e.grade.name}</small>{:else if e.detail && !e.changes.length}<small class="muted">{e.detail}</small>{/if}{#each e.changes as [was, now], i (i)}<small>{#if was}<del>{was}</del>{/if}{#if was && now}<span class="muted">{' → '}</span>{/if}{now}</small>{/each}</span>
            <time>{ago(e.at)}</time>
          </a>
        </li>
      {/each}
    </ul>
  {/snippet}
</Async>
