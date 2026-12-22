<script>
  import AddDialog from './AddDialog.svelte';
  import DeleteDialog from './DeleteDialog.svelte';
  import Detail from './Detail.svelte';
  import DownloadList from './DownloadList.svelte';
  import Login from './Login.svelte';
  import PauseDialog from './PauseDialog.svelte';
  import SettingsDialog from './SettingsDialog.svelte';
  import SpeedStrip from './SpeedStrip.svelte';
  import Icon from './Icon.svelte';
  import logo from '../../packaging/rustle.svg';
  import { api } from './lib/api.js';
  import { speed } from './lib/format.js';
  import { SegmentTracker } from './lib/tracker.js';

  const FILTERS = [
    ['all', 'All'],
    ['running', 'Downloading'],
    ['paused', 'Paused'],
    ['failed', 'Failed'],
    ['done', 'Done'],
  ];
  const HISTORY = 60;
  const RETRY_MS = 2000;
  // The server's answer to pausing a download that it cannot resume.
  const WOULD_DELETE_DATA = 409;

  let view = $state('loading'); // loading | login | ready
  let connected = $state(false);
  let jobs = $state.raw([]);
  let segments = $state.raw(new Map());
  let history = $state.raw(Array(HISTORY).fill(0));
  let settings = $state.raw(null);
  let filter = $state('all');
  let query = $state('');
  let dialog = $state(null); // null | 'add' | 'settings' | { remove: job } | { pause: job }
  let error = $state('');
  // The open download lives in the URL hash, so a phone's back button closes it.
  let hash = $state(location.hash);

  let tracker = new SegmentTracker();
  let socket;
  let retry;

  const selected = $derived(jobs.find((j) => `#${j.id}` === hash));
  const counts = $derived(Object.fromEntries(
    FILTERS.map(([key]) => [key, key === 'all' ? jobs.length : jobs.filter((j) => j.status === key).length]),
  ));
  const visible = $derived(
    jobs
      .filter((j) => filter === 'all' || j.status === filter)
      .filter((j) => j.file_name.toLowerCase().includes(query.trim().toLowerCase()))
      .toReversed(),
  );

  function show(list) {
    segments = tracker.update(list, performance.now());
    jobs = list;
  }

  function signedOut() {
    clearTimeout(retry);
    socket?.close();
    socket = undefined;
    connected = false;
    dialog = null;
    view = 'login';
  }

  /** Run an action; show its error, or the sign-in page when the session has ended. */
  async function attempt(action) {
    error = '';
    try {
      await action();
    } catch (e) {
      if (e.status === 401) signedOut();
      else error = e.message;
    }
  }

  /** Load everything, then follow live updates. A plain request goes first because a
      failed WebSocket does not tell a page whether the session has ended. */
  async function connect() {
    clearTimeout(retry);
    try {
      settings = await api('GET', '/settings');
      show(await api('GET', '/downloads'));
    } catch (e) {
      if (e.status === 401) return signedOut();
      if (view !== 'ready') error = e.message;
      retry = setTimeout(connect, RETRY_MS);
      return;
    }
    error = '';
    view = 'ready';
    const ws = new WebSocket(`${location.origin.replace(/^http/, 'ws')}/api/events`);
    socket = ws;
    ws.onmessage = (m) => {
      const data = JSON.parse(m.data);
      if (data.error) {
        error = data.error;
        return;
      }
      connected = true;
      show(data.downloads);
    };
    ws.onclose = () => {
      if (socket !== ws) return;
      connected = false;
      retry = setTimeout(connect, RETRY_MS);
    };
  }

  const refresh = async () => show(await api('GET', '/downloads'));

  const toggle = (job) =>
    attempt(async () => {
      try {
        await api('POST', `/downloads/${job.id}/${job.status === 'running' ? 'pause' : 'resume'}`);
      } catch (e) {
        if (e.status !== WOULD_DELETE_DATA) throw e;
        dialog = { pause: job };
      }
      await refresh();
    });

  async function pauseAnyway(job) {
    await api('POST', `/downloads/${job.id}/pause?discard=true`);
    await refresh();
  }

  const all = (status, action) =>
    attempt(async () => {
      const targets = jobs.filter((j) => j.status === status);
      const results = await Promise.allSettled(
        targets.map((j) => api('POST', `/downloads/${j.id}/${action}`)),
      );
      await refresh();
      const failed = results.find((r) => r.status === 'rejected' && r.reason.status !== WOULD_DELETE_DATA);
      if (failed) throw failed.reason;
      const kept = targets.filter((_, i) => results[i].status === 'rejected').map((j) => j.file_name);
      if (kept.length) throw new Error(`Not paused, because that would delete their data: ${kept.join(', ')}`);
    });

  async function remove(job, deleteFile) {
    await api('DELETE', `/downloads/${job.id}?delete_file=${deleteFile}`);
    if (selected?.id === job.id) close();
    await refresh();
  }

  const signOut = () =>
    attempt(async () => {
      await api('POST', '/logout');
      signedOut();
    });

  function close() {
    location.hash = '';
  }

  // The server sends the list only when it changes, but the chart moves on every second.
  setInterval(() => {
    if (connected) history = [...history.slice(1), jobs.reduce((sum, j) => sum + j.speed, 0)];
  }, 1000);

  connect();
</script>

<svelte:window onhashchange={() => (hash = location.hash)} />

{#if view === 'loading'}
  <main class="center"><p class="muted" role="status">{error || 'Connecting…'}</p></main>
{:else if view === 'login'}
  <Login onsignin={connect} />
{:else}
  <div class={["app", selected && "with-detail"]}>
    <header class="top">
      <div class="brand"><img src={logo} alt="" /> Rustle</div>
      <label class="search">
        <span class="sr">Search downloads</span>
        <input type="search" placeholder="Search downloads" bind:value={query} />
      </label>
      <button class="primary add" onclick={() => (dialog = 'add')}><Icon name="plus" /> Add URL</button>
    </header>

    <nav class="filters" aria-label="Filter downloads">
      {#each FILTERS as [key, label] (key)}
        <button aria-pressed={filter === key} onclick={() => (filter = key)}>
          <span>{label}</span> <span class="count">{counts[key]}</span>
        </button>
      {/each}
    </nav>

    <div class="account">
      <button onclick={() => (dialog = 'settings')}><Icon name="gear" /> Settings</button>
      <button onclick={signOut}><Icon name="exit" /> Sign out</button>
    </div>

    <main>
      {#if !connected}
        <p class="banner warn" role="status">Reconnecting to the server…</p>
      {/if}
      {#if error}
        <p class="banner bad" role="alert">
          <span>{error}</span>
          <button class="icon" aria-label="Dismiss error" onclick={() => (error = '')}><Icon name="x" /></button>
        </p>
      {/if}
      <SpeedStrip {jobs} {history} />
      <div class="actions">
        <button disabled={!counts.paused} onclick={() => all('paused', 'resume')}><Icon name="play" /> Resume all</button>
        <button disabled={!counts.running} onclick={() => all('running', 'pause')}><Icon name="pause" /> Pause all</button>
        <button onclick={() => (dialog = 'settings')}>
          <Icon name="gauge" /> {settings.speed_limit ? `Limit ${speed(settings.speed_limit)}` : 'No speed limit'}
        </button>
      </div>
      <DownloadList
        jobs={visible}
        empty={jobs.length === 0}
        selectedId={selected?.id}
        ontoggle={toggle}
        onadd={() => (dialog = 'add')}
      />
    </main>

    {#if selected}
      <Detail
        job={selected}
        segments={segments.get(selected.id) ?? []}
        root={settings.downloads_dir}
        onclose={close}
        ontoggle={() => toggle(selected)}
        onremove={() => (dialog = { remove: selected })}
      />
    {/if}
  </div>

  {#if dialog === 'add'}
    <AddDialog
      {settings}
      onclose={() => (dialog = null)}
      onadded={() => {
        dialog = null;
        filter = 'all';
        query = '';
        attempt(refresh);
      }}
    />
  {:else if dialog === 'settings'}
    <SettingsDialog {settings} onclose={() => (dialog = null)} onsaved={(s) => (settings = s)} />
  {:else if dialog?.remove}
    <DeleteDialog job={dialog.remove} onclose={() => (dialog = null)} onremove={remove} />
  {:else if dialog?.pause}
    <PauseDialog job={dialog.pause} onclose={() => (dialog = null)} onpause={pauseAnyway} />
  {/if}
{/if}
