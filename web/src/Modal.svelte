<script>
  let { title, onclose, children } = $props();
  const open = (dialog) => dialog.showModal();
</script>

<dialog {@attach open} {onclose} aria-label={title}>
  <h2>{title}</h2>
  {@render children()}
</dialog>
