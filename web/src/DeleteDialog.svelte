<script>
  import Modal from './Modal.svelte';

  let { job, onclose, onremove } = $props();
  let deleteFile = $state(false);
  let error = $state('');

  async function submit(e) {
    e.preventDefault();
    try {
      await onremove(job, deleteFile);
      onclose();
    } catch (err) {
      error = err.message;
    }
  }
</script>

<Modal title="Delete download?" {onclose}>
  <form onsubmit={submit}>
    <p class="wrap">{job.file_name}</p>
    {#if job.status === 'done'}
      <label class="check"><input type="checkbox" bind:checked={deleteFile} /> Also delete the file from disk</label>
    {:else}
      <p class="hint">The part that is already downloaded is deleted too.</p>
    {/if}
    {#if error}<p class="field-error" role="alert">{error}</p>{/if}
    <footer>
      <button type="button" onclick={onclose}>Cancel</button>
      <button class="danger solid">Delete</button>
    </footer>
  </form>
</Modal>
