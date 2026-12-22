<script>
  import logo from '../../packaging/rustle.svg';
  import { api } from './lib/api.js';

  let { onsignin } = $props();
  let password = $state('');
  let error = $state('');
  let busy = $state(false);

  async function submit(e) {
    e.preventDefault();
    busy = true;
    error = '';
    try {
      await api('POST', '/login', { password });
      await onsignin();
    } catch (err) {
      error = err.message;
    } finally {
      busy = false;
    }
  }
</script>

<main class="center">
  <form class="card" onsubmit={submit}>
    <h1 class="brand"><img src={logo} alt="" /> Rustle</h1>
    <label>
      Password
      <!-- svelte-ignore a11y_autofocus -->
      <input type="password" autocomplete="current-password" required autofocus bind:value={password} />
    </label>
    {#if error}<p class="field-error" role="alert">{error}</p>{/if}
    <button class="primary" disabled={busy}>Sign in</button>
  </form>
</main>
