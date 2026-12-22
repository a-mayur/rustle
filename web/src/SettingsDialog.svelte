<script>
  import Modal from './Modal.svelte';
  import { api } from './lib/api.js';

  const MB = 1_000_000;
  let { settings, onclose, onsaved } = $props();
  // The dialog is created each time it opens, so the current values are read once on purpose.
  // svelte-ignore state_referenced_locally
  let form = $state({
    connections: settings.connections,
    folder: settings.folder,
    limit: settings.speed_limit === null ? null : settings.speed_limit / MB,
  });
  let password = $state({ current: '', next: '', repeat: '' });
  let saved = $state({ error: '', ok: false });
  let changed = $state({ error: '', ok: false });

  async function save(e) {
    e.preventDefault();
    try {
      onsaved(
        await api('PUT', '/settings', {
          connections: form.connections,
          folder: form.folder.trim(),
          // An emptied number field is null or undefined.
          speed_limit: form.limit == null ? null : Math.round(form.limit * MB),
        }),
      );
      saved = { error: '', ok: true };
    } catch (err) {
      saved = { error: err.message, ok: false };
    }
  }

  async function changePassword(e) {
    e.preventDefault();
    if (password.next !== password.repeat) {
      changed = { error: 'The new passwords do not match.', ok: false };
      return;
    }
    try {
      await api('POST', '/password', { current: password.current, new: password.next });
      password = { current: '', next: '', repeat: '' };
      changed = { error: '', ok: true };
    } catch (err) {
      changed = { error: err.message, ok: false };
    }
  }
</script>

<Modal title="Settings" {onclose}>
  <form onsubmit={save} oninput={() => (saved.ok = false)}>
    <h3>Downloads</h3>
    <label>
      Speed limit for all downloads, MB/s
      <input type="number" min="0.001" step="any" placeholder="No limit" bind:value={form.limit} />
    </label>
    <div class="two">
      <label>
        Default folder
        <input placeholder={settings.downloads_dir} autocapitalize="off" bind:value={form.folder} />
      </label>
      <label>
        Connections
        <input type="number" min="1" max="32" required bind:value={form.connections} />
      </label>
    </div>
    <p class="hint">
      The folder is created inside {settings.downloads_dir}. The speed limit applies at once; folder and
      connections apply to new downloads.
    </p>
    {#if saved.error}<p class="field-error" role="alert">{saved.error}</p>{/if}
    <footer>
      <span class="ok" role="status">{saved.ok ? 'Saved' : ''}</span>
      <button class="primary">Save settings</button>
    </footer>
  </form>

  <form onsubmit={changePassword}>
    <h3>Password</h3>
    <label>
      Current password
      <input type="password" autocomplete="current-password" required bind:value={password.current} />
    </label>
    <div class="two even">
      <label>
        New password
        <input type="password" autocomplete="new-password" minlength="8" required bind:value={password.next} />
      </label>
      <label>
        Repeat it
        <input type="password" autocomplete="new-password" minlength="8" required bind:value={password.repeat} />
      </label>
    </div>
    <p class="hint">Changing the password signs out every other browser.</p>
    {#if changed.error}<p class="field-error" role="alert">{changed.error}</p>{/if}
    <footer>
      <span class="ok" role="status">{changed.ok ? 'Password changed' : ''}</span>
      <button>Change password</button>
    </footer>
  </form>

  <footer class="end"><button type="button" onclick={onclose}>Close</button></footer>
</Modal>
