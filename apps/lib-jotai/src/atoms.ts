// SPDX-License-Identifier: MIT
// The app's atoms: primitive atoms for the search and the team filter, an
// async atom over fetch that can be refreshed, derived read-only atoms, a
// write-only action atom, an atom persisted to localStorage, and an async
// detail atom read under Suspense.

import { atom } from "jotai";
import { atomWithRefresh, atomWithStorage, unwrap } from "jotai/utils";
import { getJson } from "./network";

export type Team = "Design" | "Engineering" | "Docs";
export type Member = { id: number; name: string; team: Team };
export type MemberDetail = Member & { bio: string; projects: string[] };

export const TEAMS: Array<Team | "All"> = ["All", "Design", "Engineering", "Docs"];

/** The members, fetched once and again on refresh; reading it suspends while it loads. */
export const membersAtom = atomWithRefresh(() => getJson<Member[]>("/api/members.json"));

/** The members without suspending: the previous list while a refresh loads. */
const currentMembersAtom = unwrap(membersAtom, (previous) => previous ?? []);

export const queryAtom = atom("");
export const teamAtom = atom<Team | "All">("All");

export const visibleMembersAtom = atom((get) => {
  const query = get(queryAtom).trim().toLowerCase();
  const team = get(teamAtom);
  return get(currentMembersAtom).filter(
    (member) => (team === "All" || member.team === team) && member.name.toLowerCase().includes(query),
  );
});

export const teamCountsAtom = atom((get) => {
  const members = get(currentMembersAtom);
  return TEAMS.map((team) => ({
    team,
    count: team === "All" ? members.length : members.filter((member) => member.team === team).length,
  }));
});

export const favoritesAtom = atomWithStorage<number[]>("demo-favorites", []);

/** A write-only action atom. */
export const toggleFavoriteAtom = atom(null, (get, set, id: number) => {
  const favorites = get(favoritesAtom);
  set(
    favoritesAtom,
    favorites.includes(id) ? favorites.filter((favorite) => favorite !== id) : [...favorites, id].sort((a, b) => a - b),
  );
});

export const favoriteMembersAtom = atom((get) => {
  const favorites = get(favoritesAtom);
  return get(currentMembersAtom).filter((member) => favorites.includes(member.id));
});

export const selectedIdAtom = atom<number | null>(null);

/** The selected member's profile: null, or a promise that suspends its reader. */
export const memberDetailAtom = atom((get) => {
  const id = get(selectedIdAtom);
  return id === null ? null : getJson<MemberDetail>(`/api/members/${id}.json`);
});
