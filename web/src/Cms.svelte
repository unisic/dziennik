<script>
  import { api, post, resource, message } from './api.svelte.js';
  import { fmtUnix, plural } from './util.js';
  import Async from './Async.svelte';
  import Icon from './Icon.svelte';
  import Markdown from './Markdown.svelte';
  import Rich from './Rich.svelte';
  import { t } from './i18n.js';

  /** `arg`: the id of the post whose answers are open; without it, the list. */
  let { arg } = $props();
  const cms = resource(() => api('admin/blog'));
  const open = $derived(arg ? cms.data?.posts?.find((p) => String(p.id) === arg) : undefined);
  /** blog.rs keeps a post's text up to this many bytes. */
  const MAX_BYTES = 50_000;
  const REACTIONS = [
    ['up', t('Podoba mi się')],
    ['down', t('Nie podoba mi się')],
  ];

  /** The post being written: its fields, the options one per line; `id` null for a new one. Null: no form. */
  let draft = $state(null);
  let busy = $state(false);
  let error = $state('');

  function edit(p) {
    error = '';
    draft = p
      ? { id: p.id, title: p.title, body: p.body, question: p.question, options: p.options.join('\n'), was: p.options.join('\n') }
      : { id: null, title: '', body: '', question: '', options: '', was: '' };
  }

  /** A .md file into the text; its first line, when a heading, becomes the title of a post that has none. */
  async function load(e) {
    const file = e.currentTarget.files?.[0];
    e.currentTarget.value = '';
    if (!file) return;
    if (file.size > MAX_BYTES) {
      error = t('Plik jest za duży: wpis może mieć najwyżej 50 kB.');
      return;
    }
    const text = await file.text();
    const heading = /^#\s+(.+?)\s*#*\s*(?:\n|$)/.exec(text);
    if (heading && !draft.title.trim()) {
      draft.title = heading[1];
      draft.body = text.slice(heading[0].length).replace(/^\s*\n/, '');
    } else {
      draft.body = text;
    }
  }

  const options = (d) => (d.question.trim() ? d.options.split('\n').map((o) => o.trim()).filter(Boolean) : []);

  async function save(e) {
    e.preventDefault();
    const list = options(draft);
    if (draft.question.trim() && (list.length < 2 || list.length > 10)) {
      error = t('Ankieta potrzebuje od 2 do 10 odpowiedzi.');
      return;
    }
    if (new TextEncoder().encode(draft.body).length > MAX_BYTES) {
      error = t('Wpis może mieć najwyżej 50 kB tekstu.');
      return;
    }
    const body = { title: draft.title, body: draft.body, question: draft.question, options: list };
    busy = true;
    error = '';
    try {
      if (draft.id === null) {
        const { id } = await post('admin/blog', body);
        location.hash = `#/cms/${id}`;
      } else {
        await api(`admin/blog/${draft.id}`, { method: 'PUT', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
      }
      cms.data = await api('admin/blog');
      draft = null;
    } catch (e) {
      error = message(e);
    } finally {
      busy = false;
    }
  }

  async function change(request) {
    busy = true;
    error = '';
    try {
      await request();
      cms.data = await api('admin/blog');
    } catch (e) {
      error = message(e);
    } finally {
      busy = false;
    }
  }
  async function removePost(p) {
    if (!confirm(t('Usunąć wpis „{title}” razem z głosami, reakcjami i komentarzami?', { title: p.title }))) return;
    await change(() => api(`admin/blog/${p.id}`, { method: 'DELETE' }));
    if (!error) location.hash = '#/cms';
  }
  function removeComment(p, c) {
    if (confirm(t('Usunąć komentarz osoby {name}?', { name: c.name }))) change(() => api(`blog/${p.id}/comments/${c.id}`, { method: 'DELETE' }));
  }

  /** Who gave `value` of `kind` under the post, oldest first. */
  const names = (p, kind, value) => p.answers.filter((a) => a.kind === kind && a.value === value).map((a) => a.name);
  const votes = (n) => `${n} ${plural(n, ['głos', 'głosy', 'głosów'])}`;
  const reactions = (n) => `${n} ${plural(n, ['reakcja', 'reakcje', 'reakcji'])}`;
  const comments = (n) => `${n} ${plural(n, ['komentarz', 'komentarze', 'komentarzy'])}`;
</script>

{#snippet form()}
  <form class="card editor" onsubmit={save}>
    <h2>{draft.id === null ? t('Nowy wpis') : t('Edycja wpisu')}</h2>
    <label>{t('Tytuł')}<input required maxlength="200" autocomplete="off" bind:value={draft.title} /></label>
    <label>{t('Treść w Markdown')}<textarea rows="12" bind:value={draft.body}></textarea></label>
    <label class="file">
      <span class="button"><Icon name="download" size={20} />{t('Wczytaj plik .md')}</span>
      <input type="file" accept=".md,.markdown,text/markdown,text/plain" onchange={load} />
    </label>
    {#if draft.body.trim()}
      <div class="preview" role="group" aria-labelledby="preview-label">
        <span id="preview-label">{t('Podgląd')}</span>
        <Markdown text={draft.body} />
      </div>
    {/if}
    <label>{t('Pytanie ankiety')}<input maxlength="300" autocomplete="off" placeholder={t('Bez pytania wpis nie ma ankiety')} bind:value={draft.question} /></label>
    {#if draft.question.trim()}
      <label>{t('Odpowiedzi, każda w osobnej linii')}<textarea rows="4" bind:value={draft.options}></textarea></label>
      {#if draft.id !== null && draft.was && options(draft).join('\n') !== draft.was}
        <p class="muted">{t('Inne odpowiedzi niż dotąd usuwają oddane głosy.')}</p>
      {/if}
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <p class="actions">
      <button class="primary" disabled={busy}>{busy ? t('Zapisywanie…') : draft.id === null ? t('Opublikuj') : t('Zapisz')}</button>
      <button type="button" onclick={() => (draft = null)}>{t('Anuluj')}</button>
    </p>
  </form>
{/snippet}

<Async r={cms}>
  {#snippet children(d)}
    {#if arg}
      <p><a class="back" href="#/cms"><Icon name="left" size={18} />{t('CMS')}</a></p>
      <h1 class="title" tabindex="-1">{open?.title ?? t('CMS')}</h1>
      {#if !open}
        <p class="center muted">{t('Tego wpisu już nie ma.')}</p>
      {:else}
        {@const p = open}
        <section class="card">
          <p class="muted">
            {t('Dodany {date}', { date: fmtUnix(p.created) })}{#if p.updated !== p.created}{' · '}{t('zmieniony {date}', { date: fmtUnix(p.updated) })}{/if}
          </p>
          <p class="actions">
            <button onclick={() => edit(p)} disabled={busy}><Icon name="pencil" size={20} />{t('Edytuj')}</button>
            <a class="button" href="#/blog/{p.id}">{t('Zobacz na blogu')}</a>
            <button onclick={() => removePost(p)} disabled={busy}><Icon name="close" size={20} />{t('Usuń wpis')}</button>
          </p>
          {#if error && !draft}<p class="error" role="alert">{error}</p>{/if}
        </section>
        {#if draft}{@render form()}{/if}
        {#if p.question}
          {@const voted = p.answers.filter((a) => a.kind === 'vote').length}
          <section class="card">
            <h2>{p.question} <span class="count">{votes(voted)}</span></h2>
            <ul class="answers">
              {#each p.options as o, i (i)}
                {@const who = names(p, 'vote', String(i))}
                <li>
                  <span>{o}</span>
                  <strong>{who.length}</strong>
                  <span class="share"><span style:width="{voted ? (100 * who.length) / voted : 0}%"></span></span>
                  {#if who.length}<small class="muted">{who.join(', ')}</small>{/if}
                </li>
              {/each}
            </ul>
          </section>
        {/if}
        <section class="card">
          <h2>{t('Reakcje')}</h2>
          <ul class="answers">
            {#each REACTIONS as [r, label] (r)}
              {@const who = names(p, 'reaction', r)}
              <li>
                <span>{label}</span>
                <strong>{who.length}</strong>
                {#if who.length}<small class="muted">{who.join(', ')}</small>{/if}
              </li>
            {/each}
          </ul>
        </section>
        <section class="card">
          <h2>{t('Komentarze')} <span class="count">{p.comments.length}</span></h2>
          {#if p.comments.length}
            <ul class="comments">
              {#each p.comments as c (c.id)}
                <li>
                  <small class="muted"><strong>{c.name}</strong>{' · '}{fmtUnix(c.at)}</small>
                  <Rich text={c.body} />
                  <button class="link" disabled={busy} onclick={() => removeComment(p, c)}>{t('Usuń')}</button>
                </li>
              {/each}
            </ul>
          {:else}
            <p class="muted">{t('Nikt jeszcze nie skomentował.')}</p>
          {/if}
        </section>
      {/if}
    {:else}
      {#if draft?.id === null}
        {@render form()}
      {:else}
        <button class="button wide primary" onclick={() => edit(null)}><Icon name="plus" size={20} />{t('Nowy wpis')}</button>
      {/if}
      {#if d.posts.length}
        <ul class="card list posts">
          {#each d.posts as p (p.id)}
            {@const voted = p.answers.filter((a) => a.kind === 'vote').length}
            <li>
              <a href="#/cms/{p.id}">
                <span class="grow">
                  <strong>{p.title}</strong>
                  <small class="muted"
                    >{[
                      fmtUnix(p.created),
                      p.question && votes(voted),
                      reactions(p.answers.length - voted),
                      comments(p.comments.length),
                    ]
                      .filter(Boolean)
                      .join(' · ')}</small
                  >
                </span>
                <span class="chev"><Icon name="right" size={18} /></span>
              </a>
            </li>
          {/each}
        </ul>
      {:else}
        <p class="center muted">{t('Na blogu nie ma jeszcze wpisów.')}</p>
      {/if}
    {/if}
  {/snippet}
</Async>
