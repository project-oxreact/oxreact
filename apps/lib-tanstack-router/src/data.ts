// SPDX-License-Identifier: MIT
// In-memory data behind the router's loaders and actions. Every call waits a
// few milliseconds so navigations really are asynchronous.

export type Task = { id: string; title: string; done: boolean };
export type Project = { id: string; name: string; owner: string; stars: number; tasks: Task[] };
export type Settings = { theme: "light" | "dark"; notifications: boolean; digest: "daily" | "weekly" | "never" };
export type CatalogItem = { id: string; title: string; tag: "ui" | "data" | "infra" };

const projects: Project[] = [
  {
    id: "apollo",
    name: "Apollo",
    owner: "Ada",
    stars: 3,
    tasks: [
      { id: "t1", title: "Draft the plan", done: true },
      { id: "t2", title: "Build the lander", done: false },
    ],
  },
  {
    id: "borealis",
    name: "Borealis",
    owner: "Grace",
    stars: 5,
    tasks: [{ id: "t3", title: "Map the sky", done: false }],
  },
  { id: "cassini", name: "Cassini", owner: "Linus", stars: 1, tasks: [] },
];

export const catalog: CatalogItem[] = [
  { id: "c1", title: "Button", tag: "ui" },
  { id: "c2", title: "Query cache", tag: "data" },
  { id: "c3", title: "Load balancer", tag: "infra" },
  { id: "c4", title: "Popover", tag: "ui" },
  { id: "c5", title: "Router", tag: "ui" },
  { id: "c6", title: "Row store", tag: "data" },
  { id: "c7", title: "Cron runner", tag: "infra" },
  { id: "c8", title: "Toast", tag: "ui" },
];

let settings: Settings = { theme: "light", notifications: false, digest: "weekly" };

const delay = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

export async function listProjects() {
  await delay(5);
  return projects.map(({ id, name, stars }) => ({ id, name, stars }));
}

export async function getProject(id: string): Promise<Project | null> {
  await delay(5);
  const project = projects.find((p) => p.id === id);
  return project ? { ...project, tasks: project.tasks.map((t) => ({ ...t })) } : null;
}

export async function starProject(id: string): Promise<number> {
  await delay(5);
  const project = projects.find((p) => p.id === id);
  if (!project) throw new Error(`no project ${id}`);
  project.stars += 1;
  return project.stars;
}

export async function getSettings(): Promise<Settings> {
  await delay(5);
  return { ...settings };
}

export async function saveSettings(next: Settings): Promise<void> {
  await delay(5);
  settings = { ...next };
}
