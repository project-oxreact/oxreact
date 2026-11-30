// SPDX-License-Identifier: MIT
import { useState, type FormEvent } from "react";
import useSWR, { SWRConfig, type SWRConfiguration } from "swr";
import useSWRInfinite from "swr/infinite";
import useSWRMutation from "swr/mutation";
import { fetcher, renameProfile, upgradePlan, type FeedPage, type Profile, type Project } from "./api";
import { NetworkPanel } from "./network";

// SWR's defaults, except that nothing depends on wall-clock time: no
// deduping window and no focus throttle, so every revalidation the script
// triggers reaches the network, and no retries.
const config: SWRConfiguration = {
  fetcher,
  provider: () => new Map(),
  dedupingInterval: 0,
  focusThrottleInterval: 0,
  shouldRetryOnError: false,
};

type Resource = { data?: unknown; isLoading: boolean; isValidating: boolean };

function stateOf(resource: Resource): string {
  if (resource.isLoading) return "loading";
  if (resource.isValidating) return "validating";
  return resource.data === undefined ? "waiting" : "ready";
}

function ProfilePanel() {
  const profile = useSWR<Profile>("/api/profile.json");
  const upgrade = useSWRMutation("/api/profile.json", () => upgradePlan());
  const [name, setName] = useState("");
  const [rename, setRename] = useState("idle");
  const state = stateOf(profile);

  async function submit(event: FormEvent) {
    event.preventDefault();
    const current = profile.data;
    const next = name.trim();
    if (current === undefined || next === "") return;
    setName("");
    setRename("saving");
    // Optimistic: the new name shows at once and is rolled back on failure.
    await profile.mutate(renameProfile(current, next), {
      optimisticData: { ...current, name: next },
      populateCache: true,
      revalidate: false,
      rollbackOnError: true,
    });
    setRename("saved");
  }

  return (
    <section className="panel">
      <h2 className="panel-title">Profile</h2>
      <div className="status" data-testid="profile-status" data-state={state}>
        profile: {state}
      </div>
      {profile.data === undefined ? (
        <p className="placeholder">Loading profile…</p>
      ) : (
        <dl className="fields" data-testid="profile">
          <dt>Name</dt>
          <dd data-testid="profile-name">{profile.data.name}</dd>
          <dt>Plan</dt>
          <dd data-testid="profile-plan" data-plan={profile.data.plan}>
            {profile.data.plan}
          </dd>
          <dt>Seats</dt>
          <dd>{profile.data.seats}</dd>
        </dl>
      )}
      <form className="form" onSubmit={submit}>
        <input
          className="input"
          data-testid="name-input"
          placeholder="New name"
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
        <button type="submit" className="btn" data-testid="rename" disabled={profile.data === undefined}>
          Rename
        </button>
      </form>
      <div className="summary" data-testid="rename-status" data-state={rename}>
        rename: {rename}
      </div>
      <div className="actions">
        <button
          type="button"
          className="btn secondary"
          data-testid="upgrade"
          disabled={profile.data === undefined || profile.data.plan === "Pro" || upgrade.isMutating}
          onClick={() => upgrade.trigger()}
        >
          {upgrade.isMutating ? "Upgrading…" : "Upgrade to Pro"}
        </button>
      </div>
    </section>
  );
}

function ProjectsPanel() {
  const { data: profile } = useSWR<Profile>("/api/profile.json");
  // Dependent fetching: the key function throws until the profile is loaded,
  // which SWR treats as "not ready yet".
  const projects = useSWR<Project[]>(() => (profile!.seats > 0 ? "/api/projects.json" : null));
  const state = stateOf(projects);
  return (
    <section className="panel">
      <h2 className="panel-title">Projects</h2>
      <div className="status" data-testid="projects-status" data-state={state}>
        projects: {state}
      </div>
      {projects.data === undefined ? (
        <p className="placeholder">Waiting for the profile…</p>
      ) : (
        <ul className="list" data-testid="projects">
          {projects.data.map((project) => (
            <li key={project.id} className="line" data-testid="project">
              <span>{project.name}</span>
              <span className="tag">{project.open} open</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function ActivityPanel() {
  const feed = useSWRInfinite<FeedPage>((index, previous: FeedPage | null) =>
    previous !== null && previous.next === null ? null : `/api/feed-${index + 1}.json`,
  );
  const pages = feed.data ?? [];
  const loadingMore = feed.isLoading || (feed.size > 0 && pages[feed.size - 1] === undefined);
  const finished = pages.length > 0 && pages[pages.length - 1].next === null;
  const state = loadingMore ? "loading" : stateOf(feed);
  return (
    <section className="panel">
      <h2 className="panel-title">Activity</h2>
      <div className="status" data-testid="feed-status" data-state={state} data-pages={pages.length}>
        feed: {pages.length} {pages.length === 1 ? "page" : "pages"} · {state}
      </div>
      <ul className="list" data-testid="feed">
        {pages.flatMap((page) =>
          page.items.map((item) => (
            <li key={item} className="line" data-testid="feed-item">
              {item}
            </li>
          )),
        )}
      </ul>
      <div className="actions">
        <button
          type="button"
          className="btn secondary"
          data-testid="load-more"
          disabled={loadingMore || finished}
          onClick={() => feed.setSize(feed.size + 1)}
        >
          {finished ? "End of feed" : loadingMore ? "Loading…" : "Load more"}
        </button>
      </div>
    </section>
  );
}

export function App() {
  return (
    <SWRConfig value={config}>
      <main className="app">
        <header className="header">
          <h1 className="title">SWR</h1>
          <span className="subtitle">revalidation, mutations, pagination</span>
        </header>
        <div className="panels">
          <ProfilePanel />
          <ProjectsPanel />
          <ActivityPanel />
        </div>
        <NetworkPanel />
      </main>
    </SWRConfig>
  );
}
