<script>
  import { api, post, resource, session, message, blogNews } from './api.svelte.js';
  import { fmtUnix, plural, BLOG_KEY, blogSeen } from './util.js';
  import Async from './Async.svelte';
  import Icon from './Icon.svelte';
  import Markdown from './Markdown.svelte';
  import Rich from './Rich.svelte';
  import { t } from './i18n.js';

  /** `arg`: the id of the post open; without it, the list. */
  let { arg } = $props();
  const blog = resource(() => api('blog'));
  const open = $derived(arg ? blog.data?.posts?.find((p) => String(p.id) === arg) : undefined);
  const admin = $derived(Boolean(session.me?.admin));
  const REACTIONS = [
    ['up', 'thumb-up', t('Podoba mi się')],
    ['down', 'thumb-down', t('Nie podoba mi się')],
  ];

  // The posts listed here are seen: the badge and the start page stop counting them as news.
  $effect(() => {
    const newest = blog.data?.posts?.[0]?.id;
    if (newest === undefined) return;
    blogNews.count = 0;
    if (newest <= blogSeen()) return;
    try {
      localStorage.setItem(BLOG_KEY, String(newest));
    } catch {
      // Storage blocked: the start page goes on counting the post as news.
    }
  });

  let busy = $state(false);
  /** A refused answer, shown in the part of the page it came from: `at` is "reaction", "poll" or "comments". */
  let failed = $state({ at: '', text: '' });
  let comment = $state('');
  /** The poll shows its options again, for a different vote. */
  let changing = $state(false);

  /** Sends what the reader gave, then reads the blog again: the server's counts replace the ones on screen. */
  async function send(at, request) {
    busy = true;
    failed = { at: '', text: '' };
    try {
      await request();
      blog.data = await api('blog');
      return true;
    } catch (e) {
      failed = { at, text: message(e) };
      return false;
    } finally {
      busy = false;
    }
  }
  const answer = (p, kind, value) => send(kind === 'vote' ? 'poll' : 'reaction', () => post(`blog/${p.id}/answer`, { kind, value }));
  async function vote(p, i) {
    if (await answer(p, 'vote', i)) changing = false;
  }
  async function write(e, p) {
    e.preventDefault();
    if (await send('comments', () => post(`blog/${p.id}/comments`, { body: comment }))) comment = '';
  }
  function remove(p, c) {
    if (confirm(t('Usunąć ten komentarz?'))) send('comments', () => api(`blog/${p.id}/comments/${c.id}`, { method: 'DELETE' }));
  }
  /** Whose a comment is: the name for an admin, for everyone else only whether it is theirs or an admin's. */
  const who = (c) => c.name ?? (c.own ? t('Ty') : c.admin ? t('Administrator') : t('Anonim'));
</script>

{#snippet refused(at)}
  {#if failed.at === at}<p class="error" role="alert">{failed.text}</p>{/if}
{/snippet}

<Async r={blog}>
  {#snippet children(d)}
    {#if arg}
      <p><a class="back" href="#/blog"><Icon name="left" size={18} />{t('Blog')}</a></p>
      <h1 class="title" tabindex="-1">{open?.title ?? t('Blog')}</h1>
      {#if !open}
        <p class="center muted">{t('Tego wpisu już nie ma.')}</p>
      {:else}
        {@const p = open}
        <article class="card post">
          <small class="muted">{fmtUnix(p.created)}</small>
          <Markdown text={p.body} />
          <div class="reactions" role="group" aria-label={t('Reakcje')}>
            {#each REACTIONS as [r, icon, label] (r)}
              <button
                aria-pressed={p.reaction === r}
                aria-label="{label}: {p.reactions[r]}"
                title={label}
                disabled={busy}
                onclick={() => answer(p, 'reaction', p.reaction === r ? null : r)}><Icon name={icon} size={20} />{p.reactions[r]}</button
              >
            {/each}
          </div>
          {@render refused('reaction')}
        </article>
        {#if p.question}
          {@const total = p.votes.reduce((a, b) => a + b, 0)}
          <section class="card poll">
            <h2>{p.question}</h2>
            {#if p.vote === null || changing}
              <div class="options">
                {#each p.options as o, i (i)}<button aria-pressed={p.vote === i} disabled={busy} onclick={() => vote(p, i)}>{o}</button>{/each}
              </div>
            {:else}
              <ul class="results">
                {#each p.options as o, i (i)}
                  <li>
                    <span>{o}{#if p.vote === i}<span class="muted">{' · '}{t('Twój głos')}</span>{/if}</span>
                    <strong>{p.votes[i]}</strong>
                    <span class="share" class:mine={p.vote === i}><span style:width="{total ? (100 * p.votes[i]) / total : 0}%"></span></span>
                  </li>
                {/each}
              </ul>
              <p class="actions">
                <button class="link" onclick={() => (changing = true)}>{t('Zmień głos')}</button>
                <button class="link" disabled={busy} onclick={() => answer(p, 'vote', null)}>{t('Wycofaj głos')}</button>
              </p>
            {/if}
            {@render refused('poll')}
          </section>
        {/if}
        <section class="card">
          <h2>{t('Komentarze')}</h2>
          {#if p.comments.length}
            <ul class="comments">
              {#each p.comments as c (c.id)}
                <li>
                  <small class="muted"><strong>{who(c)}</strong>{' · '}{fmtUnix(c.at)}</small>
                  <Rich text={c.body} />
                  {#if c.own || admin}<button class="link" disabled={busy} onclick={() => remove(p, c)}>{t('Usuń')}</button>{/if}
                </li>
              {/each}
            </ul>
          {:else}
            <p class="muted">{t('Nikt jeszcze nie skomentował.')}</p>
          {/if}
          <form class="comment" onsubmit={(e) => write(e, p)}>
            <label>{t('Twój komentarz')}<textarea rows="3" maxlength="2000" required bind:value={comment}></textarea></label>
            <button class="primary" disabled={busy}>{busy ? t('Wysyłanie…') : t('Wyślij')}</button>
          </form>
          {@render refused('comments')}
        </section>
        <p class="muted">
          {t('Administrator widzi Twoje imię i nazwisko z Librusa przy głosie, reakcji i komentarzu. Inni widzą tylko liczby i komentarze bez podpisu.')}
        </p>
      {/if}
    {:else}
      {#if admin}<a class="button wide" href="#/cms"><Icon name="pencil" size={20} />{t('CMS: wpisy i wyniki')}</a>{/if}
      {#if d.posts.length}
        <ul class="card list posts">
          {#each d.posts as p (p.id)}
            {@const n = p.comments.length}
            <li>
              <a href="#/blog/{p.id}">
                <span class="tile"><Icon name="chat" size={20} /></span>
                <span class="grow">
                  <strong>{p.title}</strong>
                  <small class="muted"
                    >{[
                      fmtUnix(p.created),
                      p.question && (p.vote === null ? t('ankieta czeka na Twój głos') : t('ankieta')),
                      n && `${n} ${plural(n, ['komentarz', 'komentarze', 'komentarzy'])}`,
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
