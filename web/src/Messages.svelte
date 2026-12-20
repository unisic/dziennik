<script>
  import { untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import { api, put, synergia, resource, byId, message } from './api.svelte.js';
  import { viaWeb, useWeb, folder as webFolder, message as webMessage, fileLink, refreshUnread } from './webmail.js';
  import { hue } from './Lessons.svelte';
  import { fmtUnix, ago, person, plain, initials, plural, localInput, nameRole, glide } from './util.js';
  import Async from './Async.svelte';
  import Rich from './Rich.svelte';
  import Icon from './Icon.svelte';
  import Compose from './Compose.svelte';
  import Files from './Files.svelte';
  import { t } from './i18n.js';

  /** `arg` from the route: `<id>` opens a message, `nowa` writes one, `nowa/<id>` answers <id>, `zaplanowana/<id>` opens a scheduled one. */
  let { login, arg } = $props();

  /**
   * An account without Mobilne Dodatki gets no messages from the API, so they are read from the Synergia website
   * (webmail.js): both folders, attachments and writing. Their ids carry the folder, like "5-123".
   */
  let onWeb = $state(untrack(() => viaWeb(login)));
  const fromWeb = (id) => String(id).includes('-');

  const LIMIT = 300;
  // ponytail: stops after 1200 messages; page backwards from the newest if an account ever has more.
  const MAX_PAGES = 4;
  const QUERY = 'alternativeBody=true&changeNewLine=1';
  const flag = (v) => Boolean(Number(v));

  /** Sender and receiver names come from Messages/User, which takes at most 10 ids per call. */
  async function people(login, ids) {
    const list = [...new Set(ids.map(String))].filter((id) => id && id !== '0');
    const chunks = [];
    for (let i = 0; i < list.length; i += 10) chunks.push(list.slice(i, i + 10).join(','));
    const res = await Promise.all(
      chunks.map((c) => synergia(login, `Messages/User/${c}`).then((r) => r.Users ?? [r.User], () => [])),
    );
    return byId(res.flat().filter(Boolean));
  }

  async function apiList(login) {
    const all = [];
    for (let page = 1; page <= MAX_PAGES; page++) {
      const r = await synergia(login, `Messages?${QUERY}&afterId=1&limit=${LIMIT}&getAllTypes=1&page=${page}`);
      all.push(...(r.Messages ?? []));
      if ((r.Messages ?? []).length < LIMIT) break;
    }
    const live = all.filter((m) => !flag(m.inTrash));
    const users = await people(login, live.flatMap((m) => [m.Sender?.Id, ...(m.Receiver ?? []).map((x) => x.Id)]));
    return live
      .map((m) => {
        const sent = flag(m.inSended);
        return {
          id: m.Id,
          title: plain(m.Subject) || t('(bez tematu)'),
          who: sent
            ? (m.Receiver ?? []).map((x) => person(users.get(String(x.Id)))).join(', ')
            : person(users.get(String(m.Sender?.Id))),
          date: m.SendDate,
          sent,
          unread: !sent && String(m.ReadDates?.[0]?.ReadDate) === '0',
        };
      })
      .sort((p, q) => Number(q.date) - Number(p.date));
  }

  /** The first refusal switches this student to the website; `onWeb` then runs the list again from there. */
  const loadList = (login) =>
    apiList(login).catch((e) => {
      if (e.message !== 'premium') throw e;
      useWeb(login);
      onWeb = true;
      return [];
    });

  const loadScheduled = (login) => api(`scheduled/${encodeURIComponent(login)}`).then((r) => r.messages ?? []);

  /** Messages opened on this visit: the list remembered from before still has them unread until it reloads. */
  const opened = new SvelteSet();
  const unread = (m) => m.unread && !opened.has(String(m.id));

  async function loadOne(login, id) {
    const one = await (fromWeb(id) ? webMessage(login, id) : apiOne(login, id));
    opened.add(id);
    return one;
  }

  async function apiOne(login, id) {
    // Opening a message through the API marks it read.
    const m = (await synergia(login, `Messages/${id}?${QUERY}`)).Message;
    if (!m) throw new Error('http_404');
    const users = await people(login, [m.Sender?.Id, ...(m.Receivers ?? []).map((x) => x.Id)]);
    refreshUnread(login);
    return {
      title: plain(m.Subject) || t('(bez tematu)'),
      from: person(users.get(String(m.Sender?.Id))),
      to: (m.Receivers ?? []).map((x) => person(users.get(String(x.Id)))).join(', '),
      date: m.SendDate,
      body: plain(m.Body),
      files: m.MessageFiles ?? [],
      // Flagged as having attachments, but the list did not come with the message.
      unlisted: flag(m.AddedFiles) && !m.MessageFiles?.length,
    };
  }

  const scheduledRoute = $derived(/^zaplanowana\/(\d+)$/.exec(arg ?? ''));
  const scheduledId = $derived(scheduledRoute ? Number(scheduledRoute[1]) : null);
  const route = $derived(scheduledId ? null : /^(?:((?:\d-)?\d+)|nowa(?:\/((?:\d-)?\d+))?)$/.exec(arg ?? ''));
  const id = $derived(route?.[1] ?? route?.[2] ?? null);
  const composing = $derived(Boolean(route) && route[1] === undefined);
  let folder = $state('in');
  let search = $state('');
  const query = $derived(search.trim().toLowerCase());
  let reload = $state(0);
  let sentId = $state(null);
  let scheduledToast = $state('');
  const data = resource(
    () =>
      (reload,
      scheduledId
        ? loadScheduled(login)
        : id
          ? loadOne(login, id)
          : composing
            ? Promise.resolve(null)
            : folder === 'scheduled'
              ? loadScheduled(login)
              : onWeb
                ? webFolder(login, folder)
                : loadList(login)),
    () =>
      scheduledId
        ? undefined
        : id
          ? `message/${login}/${id}`
          : composing
            ? undefined
            : folder === 'scheduled'
              ? undefined
              : `messages/${login}/${onWeb ? folder : 'api'}`,
  );

  let marking = $state(false);
  let markError = $state('');

  /** Synergia has no mark-read call: fetching a message is what marks it, so read each unread one, 4 at a time. */
  async function markAll(list) {
    const queue = list.filter(unread).map((m) => m.id);
    // Asked first: a message once fetched stays read, and a school can see that it was opened.
    if (!confirm(`Oznaczyć wszystkie nieprzeczytane wiadomości (${queue.length}) jako przeczytane? Librus zapisze je jako otwarte i nie da się tego cofnąć.`)) return;
    marking = true;
    markError = '';
    const worker = async () => {
      while (queue.length) await (onWeb ? webMessage(login, queue.pop()) : synergia(login, `Messages/${queue.pop()}?${QUERY}`));
    };
    try {
      await Promise.all(Array.from({ length: Math.min(4, queue.length) }, worker));
    } catch (e) {
      markError = message(e);
    }
    marking = false;
    refreshUnread(login);
    reload++;
  }

  function sent(newId) {
    sentId = newId ? String(newId) : null;
    folder = 'out';
    // The form's history entry becomes the sent message, so going back does not open an empty form again.
    const from = history.state?.from;
    location.replace(newId ? `#/wiadomosci/${newId}` : '#/wiadomosci');
    history.replaceState({ from }, '');
  }

  function scheduled(newId) {
    scheduledToast = t('Wiadomość zaplanowana.');
    folder = 'scheduled';
    reload++;
    const from = history.state?.from;
    location.replace(newId ? `#/wiadomosci/zaplanowana/${newId}` : '#/wiadomosci');
    history.replaceState({ from }, '');
  }

  const currentScheduled = $derived(scheduledId && Array.isArray(data.data) ? data.data.find((m) => m.id === scheduledId) ?? null : null);
  let rescheduleAt = $state('');
  let schedBusy = $state(false);
  let schedError = $state('');

  $effect(() => {
    if (!currentScheduled) return;
    const base = Math.max(currentScheduled.sendAt, Math.floor(Date.now() / 1000) + 3600);
    rescheduleAt = localInput(base);
    schedError = '';
  });

  async function reschedule(e) {
    e.preventDefault();
    schedError = '';
    const ts = Math.floor(new Date(rescheduleAt).getTime() / 1000);
    if (!Number.isFinite(ts) || ts < Math.floor(Date.now() / 1000) + 30) {
      return (schedError = t('Wybierz datę i godzinę w przyszłości.'));
    }
    schedBusy = true;
    try {
      await put(`scheduled/${encodeURIComponent(login)}/${scheduledId}`, { sendAt: ts });
      scheduledToast = t('Zmieniono termin wysłania.');
      reload++;
    } catch (err) {
      schedError = message(err);
    } finally {
      schedBusy = false;
    }
  }

  async function cancelScheduled() {
    schedError = '';
    schedBusy = true;
    try {
      await api(`scheduled/${encodeURIComponent(login)}/${scheduledId}`, { method: 'DELETE' });
      scheduledToast = '';
      folder = 'scheduled';
      reload++;
      location.replace('#/wiadomosci');
    } catch (err) {
      schedError = message(err);
    } finally {
      schedBusy = false;
    }
  }
</script>

{#if composing}
  <Async r={data}>
    {#snippet children(original)}
      <Compose {login} {original} replyId={id} onsent={sent} onscheduled={scheduled} />
    {/snippet}
  </Async>
{:else if scheduledId}
  <p><a class="back" href="#/wiadomosci" onclick={() => { folder = 'scheduled'; scheduledToast = ''; }}><Icon name="left" size={18} />{t('Zaplanowane')}</a></p>
  <h1 class="title" tabindex="-1">{currentScheduled?.subject || t('Zaplanowana wiadomość')}</h1>
  {#if scheduledToast}<p class="toast" role="status">{scheduledToast}</p>{/if}
  <Async r={data} empty={t('Brak zaplanowanych wiadomości.')}>
    {#snippet children()}
      {#if !currentScheduled}
        <p class="center muted" role="status">{t('Ta wiadomość została już wysłana albo anulowana.')}</p>
      {:else}
        {@const to = currentScheduled.receiverNames?.join(', ') || '…'}
        <article class="card message">
          <div class="meta">
            <span class="avatar small hue" style:--hue={hue({ Name: to }, false)} aria-hidden="true">{initials(to)}</span>
            <p>
              <strong>{t('Do:')} {to}</strong><br />
              <span class="muted">{t('Zaplanowano na:')} {fmtUnix(currentScheduled.sendAt)}</span>
            </p>
          </div>
          {#if currentScheduled.error}
            <p class="error" role="alert">{t('Nie udało się wysłać:')} {message({ message: currentScheduled.error })}</p>
          {/if}
          <Rich text={currentScheduled.body} />
        </article>
        <form class="card compose scheduled-actions" onsubmit={reschedule}>
          <label>
            {t('Data i godzina wysłania')}
            <input type="datetime-local" name="sendAt" required min={localInput(Math.floor(Date.now() / 1000) + 60)} bind:value={rescheduleAt} />
          </label>
          {#if schedError}<p class="error" role="alert">{schedError}</p>{/if}
          <div class="row-actions">
            <button class="primary" disabled={schedBusy}>{currentScheduled.error ? t('Ponów wysyłkę') : t('Zmień termin')}</button>
            <button type="button" class="danger" disabled={schedBusy} onclick={cancelScheduled}>{t('Anuluj wysłanie')}</button>
          </div>
        </form>
      {/if}
    {/snippet}
  </Async>
{:else if id}
  <p><a class="back" href="#/wiadomosci"><Icon name="left" size={18} />{t('Wiadomości')}</a></p>
  <!-- The subject names the view; until the message is in it is just a message. -->
  <h1 class="title" tabindex="-1">{(!Array.isArray(data.data) && data.data?.title) || t('Wiadomość')}</h1>
  {#if sentId === id}<p class="toast" role="status">{t('Wiadomość wysłana.')}</p>{/if}
  <Async r={data}>
    {#snippet children(m)}
      <article class="card message">
        <div class="meta">
          <span class="avatar small hue" style:--hue={hue({ Name: m.from || m.to }, false)} aria-hidden="true">{initials(m.from || m.to)}</span>
          <p>
            {#if m.from}{t('Od:')} <strong>{m.from}</strong>{#if m.role}<span class="muted">{' · '}{m.role}</span>{/if}<br />{/if}
            <span class="muted">{#if m.to}{t('Do:')} {m.to}<br />{/if}{fmtUnix(m.date)}</span>
          </p>
        </div>
        {#if m.reads?.length}
          <ul class="reads">
            {#each m.reads as r, i (i)}
              <li class:muted={!r.at}>
                <Icon name={r.at ? 'check' : 'close'} size={16} />
                {m.reads.length > 1 ? `${r.who}: ` : ''}{r.at ? t('przeczytana {date}', { date: fmtUnix(r.at) }) : t('nieprzeczytana')}
              </li>
            {/each}
          </ul>
        {/if}
        <Rich text={m.body} />
        {#if m.files.length}
          <Files link={(f) => (fromWeb(id) ? fileLink(login, id, f) : synergia(login, `Messages/Attachment/${id}-${f.Id}`))} files={m.files} />
        {:else if m.unlisted}
          <p class="note-line muted">
            <Icon name="paperclip" size={18} />
            <span>{t('Wiadomość ma załączniki, ale Librus nie podaje ich listy. Pobierzesz je w oficjalnej aplikacji Librusa albo na')} <a href="https://synergia.librus.pl" target="_blank" rel="noopener">synergia.librus.pl</a>.</span>
          </p>
        {/if}
      </article>
      <!-- On the website only a received message (folder 5) has a reply form. -->
      {#if !fromWeb(id) || id.startsWith('5-')}<div class="dock"><a class="button wide primary" href="#/wiadomosci/nowa/{id}"><Icon name="reply" size={20} />{t('Odpowiedz')}</a></div>{/if}
    {/snippet}
  </Async>
{:else}
  <div class="toolbar">
    <div class="segmented" role="group" aria-label={t('Folder')} use:glide={'[aria-pressed="true"]'}><span class="glide" aria-hidden="true"></span>
      <button aria-pressed={folder === 'in'} onclick={() => (folder = 'in')}>{t('Odebrane')}</button>
      <button aria-pressed={folder === 'out'} onclick={() => (folder = 'out')}>{t('Wysłane')}</button>
      <button aria-pressed={folder === 'scheduled'} onclick={() => (folder = 'scheduled')}>{t('Zaplanowane')}</button>
    </div>
    <a class="button primary" href="#/wiadomosci/nowa"><Icon name="pencil" size={20} /><span>{t('Napisz')}</span></a>
  </div>
  {#if folder === 'scheduled'}
    <Async r={data} empty={t('Brak zaplanowanych wiadomości.')}>
      {#snippet children(list)}
        {@const shown = query ? list.filter((m) => `${(m.receiverNames ?? []).join(' ')} ${m.subject}`.toLowerCase().includes(query)) : list}
        {#if list.length}
          <input class="search" type="search" placeholder={t('Szukaj odbiorcy lub tematu…')} aria-label={t('Szukaj w wiadomościach')} autocomplete="off" enterkeyhint="search" bind:value={search} />
        {/if}
        {#if !shown.length}
          <p class="center muted" role="status">{query ? t('Brak wiadomości pasujących do wyszukiwania.') : t('Brak zaplanowanych wiadomości.')}</p>
        {:else}
          <ul class="card list messages">
            {#each shown as m (m.id)}
              {@const who = m.receiverNames?.join(', ') || '…'}
              <li>
                <a href="#/wiadomosci/zaplanowana/{m.id}" onclick={() => (scheduledToast = '')}>
                  <span class="avatar hue" style:--hue={hue({ Name: who }, false)} aria-hidden="true">{initials(who)}</span>
                  <span class="grow">
                    <span class="subject"><span>{m.subject}</span></span>
                    <small class="who">{t('Do:')} {who}</small>
                  </span>
                  {#if m.error}
                    <time class="sched-err">{t('Błąd wysyłki')}</time>
                  {:else}
                    <time title={fmtUnix(m.sendAt)}>{fmtUnix(m.sendAt)}</time>
                  {/if}
                </a>
              </li>
            {/each}
          </ul>
        {/if}
      {/snippet}
    </Async>
  {:else}
    <Async r={data} empty={t('Brak wiadomości.')}>
      {#snippet children(list)}
        {@const inFolder = list.filter((m) => m.sent === (folder === 'out'))}
        {@const shown = query ? inFolder.filter((m) => `${m.who} ${m.title}`.toLowerCase().includes(query)) : inFolder}
        {#if inFolder.length}
          <input class="search" type="search" placeholder={t('Szukaj nadawcy lub tematu…')} aria-label={t('Szukaj w wiadomościach')} autocomplete="off" enterkeyhint="search" bind:value={search} />
        {/if}
        {@const unreadCount = folder === 'in' ? inFolder.filter(unread).length : 0}
        {#if unreadCount}
          <!-- The list's own header: how many are new, and the one action on all of them. -->
          <div class="list-head">
            <span><strong class="new">{unreadCount}</strong> {plural(unreadCount, ['nieprzeczytana', 'nieprzeczytane', 'nieprzeczytanych'])}</span>
            <button class="link mark-all" disabled={marking} onclick={() => markAll(inFolder)}>
              <Icon name="check" size={16} />{marking ? t('Oznaczanie…') : t('Oznacz jako przeczytane')}
            </button>
          </div>
        {/if}
        {#if markError}<p class="error" role="alert">{markError}</p>{/if}
        {#if !shown.length}
          <p class="center muted" role="status">{query ? t('Brak wiadomości pasujących do wyszukiwania.') : t('Brak wiadomości.')}</p>
        {:else}
          <ul class="card list messages">
            {#each shown as m (m.id)}
              {@const [name, role] = m.role ? [m.who, m.role.toLowerCase()] : nameRole(m.who)}
              <li class:unread={unread(m)}>
                <a href="#/wiadomosci/{m.id}">
                  <span class="avatar hue" style:--hue={hue({ Name: name }, false)} aria-hidden="true">{initials(name)}</span>
                  <span class="grow">
                    <span class="subject"><span>{m.title}</span></span>
                    <small class="who">{folder === 'out' ? `${t('Do:')} ` : ''}{name}{#if role}<span class="role">{' · '}{role}</span>{/if}</small>
                  </span>
                  <time title={fmtUnix(m.date)}>{ago(m.date)}</time>
                </a>
              </li>
            {/each}
          </ul>
        {/if}
      {/snippet}
    </Async>
  {/if}
{/if}
