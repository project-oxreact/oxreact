// SPDX-License-Identifier: MIT
// The app's backend. Reads fetch the static JSON under public/api. The pack
// serves files for GET only, so writes are kept in memory here and merged
// into later reads, as a server would.

import { getJson, request } from "./network";

export type Profile = { name: string; plan: string; seats: number };
export type Project = { id: number; name: string; open: number };
export type FeedPage = { items: string[]; next: number | null };

const profileChanges: Partial<Profile> = {};

/** SWR's fetcher: every key is the path it reads. */
export async function fetcher<T>(path: string): Promise<T> {
  const data = await getJson<T>(path);
  return path === "/api/profile.json" ? { ...data, ...profileChanges } : data;
}

export async function renameProfile(profile: Profile, name: string): Promise<Profile> {
  await request("PATCH /api/profile");
  profileChanges.name = name;
  return { ...profile, name };
}

export async function upgradePlan(): Promise<void> {
  await request("POST /api/upgrade");
  profileChanges.plan = "Pro";
}
