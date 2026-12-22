<script>
  import Icon from './Icon.svelte';
  import { fileType, info, percent } from './lib/format.js';

  let { jobs, empty, selectedId, ontoggle, onadd } = $props();
</script>

{#if empty}
  <div class="empty">
    <p>No downloads yet.</p>
    <button class="primary" onclick={onadd}><Icon name="plus" /> Add URL</button>
  </div>
{:else if jobs.length === 0}
  <p class="empty">No downloads match this filter.</p>
{:else}
  <ul class="list">
    {#each jobs as job (job.id)}
      <li class={[job.status, job.id === selectedId && "selected"]}>
        <span class="badge" aria-hidden="true">{fileType(job.file_name)}</span>
        <div class="body">
          <a href="#{job.id}" class="name" title={job.file_name}>{job.file_name}</a>
          <progress max="100" value={percent(job) ?? (job.status === 'running' ? null : 0)} aria-label="Progress of {job.file_name}"></progress>
          <span class="meta">{info(job)}</span>
        </div>
        {#if job.status === 'done'}
          <span class="pct">Done</span>
        {:else}
          <span class="pct">{percent(job) === null ? '' : `${Math.floor(percent(job))}%`}</span>
          <button
            class="icon"
            aria-label="{job.status === 'running' ? 'Pause' : 'Resume'} {job.file_name}"
            onclick={() => ontoggle(job)}
          >
            <Icon name={job.status === 'running' ? 'pause' : 'play'} />
          </button>
        {/if}
      </li>
    {/each}
  </ul>
{/if}
