// SPDX-License-Identifier: MIT
import { useAtom, useAtomValue, useSetAtom } from "jotai";
import { Suspense } from "react";
import {
  favoriteMembersAtom,
  favoritesAtom,
  memberDetailAtom,
  membersAtom,
  queryAtom,
  selectedIdAtom,
  teamAtom,
  teamCountsAtom,
  toggleFavoriteAtom,
  visibleMembersAtom,
} from "./atoms";
import { NetworkPanel } from "./network";

function MemberList() {
  // Suspends until the members load, and again while they refresh.
  useAtomValue(membersAtom);
  const visible = useAtomValue(visibleMembersAtom);
  const favorites = useAtomValue(favoritesAtom);
  const toggleFavorite = useSetAtom(toggleFavoriteAtom);
  const [selected, setSelected] = useAtom(selectedIdAtom);
  if (visible.length === 0) return <p className="placeholder">No members match.</p>;
  return (
    <ul className="list" data-testid="members" data-count={visible.length}>
      {visible.map((member) => (
        <li key={member.id} className="item" data-testid="member" data-id={member.id}>
          <button
            type="button"
            className="check"
            data-testid="favorite"
            aria-pressed={favorites.includes(member.id)}
            aria-label={`Favorite ${member.name}`}
            onClick={() => toggleFavorite(member.id)}
          />
          <button
            type="button"
            className={member.id === selected ? "name selected" : "name"}
            data-testid="select"
            aria-pressed={member.id === selected}
            onClick={() => setSelected(member.id)}
          >
            {member.name}
          </button>
          <span className="tag">{member.team}</span>
        </li>
      ))}
    </ul>
  );
}

function Members() {
  const [query, setQuery] = useAtom(queryAtom);
  const [team, setTeam] = useAtom(teamAtom);
  const counts = useAtomValue(teamCountsAtom);
  const refresh = useSetAtom(membersAtom);
  return (
    <section className="panel">
      <h2 className="panel-title">Members</h2>
      <div className="form">
        <input
          className="input"
          data-testid="search"
          placeholder="Search by name"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <button type="button" className="btn secondary" data-testid="reload" onClick={() => refresh()}>
          Reload
        </button>
      </div>
      <div className="filters" role="group" aria-label="Team">
        {counts.map(({ team: value, count }) => (
          <button
            key={value}
            type="button"
            className="chip"
            data-testid={`team-${value}`}
            aria-pressed={team === value}
            onClick={() => setTeam(value)}
          >
            {value} {count}
          </button>
        ))}
      </div>
      <Suspense fallback={<p className="placeholder">Loading members…</p>}>
        <MemberList />
      </Suspense>
    </section>
  );
}

function Profile() {
  const detail = useAtomValue(memberDetailAtom);
  if (detail === null) return <p className="placeholder">Select a member.</p>;
  return (
    <article data-testid="profile" data-id={detail.id}>
      <h3 className="detail-title">{detail.name}</h3>
      <div className="detail-meta">{detail.team}</div>
      <p className="detail-body">{detail.bio}</p>
      <div className="summary">Projects: {detail.projects.join(", ")}</div>
    </article>
  );
}

function Favorites() {
  const members = useAtomValue(favoriteMembersAtom);
  const ids = useAtomValue(favoritesAtom);
  return (
    <section className="panel">
      <h2 className="panel-title">Favorites</h2>
      <div className="status" data-testid="favorite-count" data-count={ids.length}>
        {ids.length} starred
      </div>
      {members.length === 0 ? (
        <p className="placeholder">No favorites yet.</p>
      ) : (
        <ul className="list">
          {members.map((member) => (
            <li key={member.id} className="line" data-testid="favorite-member">
              {member.name}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

export function App() {
  return (
    <main className="app">
      <header className="header">
        <h1 className="title">Jotai</h1>
        <span className="subtitle">atoms, derived atoms, async atoms, Suspense</span>
      </header>
      <div className="panels">
        <Members />
        <div className="stack">
          <section className="panel">
            <h2 className="panel-title">Profile</h2>
            <Suspense fallback={<p className="placeholder">Loading profile…</p>}>
              <Profile />
            </Suspense>
          </section>
          <Favorites />
        </div>
      </div>
      <NetworkPanel />
    </main>
  );
}
