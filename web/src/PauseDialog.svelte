<script>
  import Modal from './Modal.svelte';

  let { job, onclose, onpause } = $props();
  let error = $state('');

  async function submit(e) {
    e.preventDefault();
    try {
      await onpause(job);
      onclose();
    } catch (err) {
      error = err.message;
    }
  }
</script>

<Modal title="Pause and start over later?" {onclose}>
  <form onsubmit={submit}>
    <p class="wrap">{job.file_name}</p>
    <p class="hint">
      The server cannot resume this download. A pause deletes the part that is already downloaded.
    </p>
    {#if error}<p class="field-error" role="alert">{error}</p>{/if}
    <footer>
      <button type="button" onclick={onclose}>Keep downloading</button>
      <button class="danger solid">Pause anyway</button>
    </footer>
  </form>
</Modal>
