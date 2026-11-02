/** The app's front page when there is nothing to show yet (no board in the URL and no public runs):
 *  what this is and the three ways in, instead of an empty dashboard. */
export default function Welcome() {
  return (
    <div class="live-wait welcome" role="region" aria-label="welcome">
      <h2 class="wsub">Track your training runs. No signup to start.</h2>
      <div>Keep using wandb: point it here and watch the board update live.</div>
      <div class="welcome-actions">
        <a class="btn" href="#new">Start tracking</a>
        <a class="btn" href="#view=explore">Browse public boards</a>
        <a class="btn" href="#view=login">Sign in</a>
      </div>
      <div class="dim">Have a board link already? Open it. New here? <a href="https://modgrad.com/docs">Read the quickstart</a>.</div>
    </div>
  );
}
