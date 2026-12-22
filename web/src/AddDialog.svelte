<script>
  import Modal from './Modal.svelte';
  import { api } from './lib/api.js';
  import { isHttpUrl, nameFromUrl, size } from './lib/format.js';

  let { settings, onclose, onadded } = $props();
  // The dialog is created each time it opens, so the defaults are read once on purpose.
  // svelte-ignore state_referenced_locally
  const { connections: defaultConnections, folder: defaultFolder } = settings;
  let url = $state('');
  let fileName = $state('');
  let folder = $state(defaultFolder);
  let connections = $state(defaultConnections);
  let check = $state.raw(null); // null | { busy } | { probe } | { error }
  let error = $state('');
  let busy = $state(false);

  // Check the URL shortly after typing stops; a newer URL discards the older answer.
  $effect(() => {
    const target = url.trim();
    check = null;
    if (!isHttpUrl(target)) return;
    let current = true;
    const timer = setTimeout(async () => {
      check = { busy: true };
      let result;
      try {
        result = { probe: await api('POST', '/probe', { url: target }) };
      } catch (e) {
        result = { error: e.message };
      }
      if (current) check = result;
    }, 400);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  });

  async function submit(e) {
    e.preventDefault();
    busy = true;
    error = '';
    try {
      await api('POST', '/downloads', {
        url: url.trim(),
        file_name: fileName.trim() || null,
        folder: folder.trim(),
        connections,
      });
      onadded();
    } catch (err) {
      error = err.message;
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Add download" {onclose}>
  <form onsubmit={submit}>
    <label>
      URL
      <!-- svelte-ignore a11y_autofocus -->
      <input type="url" required autofocus placeholder="https://" autocapitalize="off" bind:value={url} />
    </label>
    <div class="probe" aria-live="polite">
      {#if check?.busy}
        <span class="muted">Checking the link…</span>
      {:else if check?.error}
        <span class="field-error">{check.error}</span>
      {:else if check?.probe}
        <b>{check.probe.total == null ? 'Unknown size' : size(check.probe.total)}</b>
        <span>{check.probe.ranges ? 'Parallel connections and resume work' : 'One connection, cannot resume'}</span>
      {:else}
        <span class="muted">Paste a link to see its size.</span>
      {/if}
    </div>
    <label>
      File name
      <input placeholder={nameFromUrl(url.trim()) || 'Name for the file'} autocapitalize="off" bind:value={fileName} />
    </label>
    <div class="two">
      <label>
        Folder
        <input placeholder={settings.downloads_dir} autocapitalize="off" bind:value={folder} />
      </label>
      <label>
        Connections
        <input type="number" min="1" max="32" required bind:value={connections} />
      </label>
    </div>
    <p class="hint">Folders are created inside {settings.downloads_dir}, for example <code>iso/linux</code>.</p>
    {#if error}<p class="field-error" role="alert">{error}</p>{/if}
    <footer>
      <button type="button" onclick={onclose}>Cancel</button>
      <button class="primary" disabled={busy}>Download</button>
    </footer>
  </form>
</Modal>
