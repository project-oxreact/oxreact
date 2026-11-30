// SPDX-License-Identifier: MIT
// TanStack Router with code-based routes: nested routes with params and
// loaders, validated search params, a beforeLoad redirect, loaders that
// throw notFound(), a root not-found component and router.invalidate().

import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import {
  Link,
  Outlet,
  createRootRoute,
  createRoute,
  createRouter,
  notFound,
  redirect,
  useLocation,
  useMatches,
  useNavigate,
  useRouter,
  useRouterState,
} from "@tanstack/react-router";
import { catalog, getProject, listProjects, starProject } from "./data";

type Crumbed = { crumb?: string };

function Layout() {
  const router = useRouter();
  const location = useLocation();
  const status = useRouterState({ select: (state) => state.status });
  const matches = useMatches();
  const [pops, setPops] = useState(0);

  useEffect(() => {
    const onPopState = () => setPops((n) => n + 1);
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  const crumbs = matches
    .map((match) => ({ id: match.id, label: (match.loaderData as Crumbed | undefined)?.crumb }))
    .filter((crumb) => crumb.label);

  return (
    <div className="shell">
      <header className="bar">
        <span className="brand">Acme Routes</span>
        <nav className="nav">
          <Link to="/" activeOptions={{ exact: true }} data-testid="nav-home">
            Home
          </Link>
          <Link to="/projects" data-testid="nav-projects">
            Projects
          </Link>
          <Link to="/search" search={{ q: "", tag: "all", sort: "asc" }} data-testid="nav-search">
            Search
          </Link>
          <Link to="/admin" data-testid="nav-admin">
            Admin
          </Link>
          <a href="/nowhere/at-all?from=nav" data-testid="nav-missing" onClick={(event) => {
            event.preventDefault();
            void router.navigate({ href: "/nowhere/at-all?from=nav" });
          }}>
            Broken link
          </a>
        </nav>
      </header>
      <div className="toolbar">
        <button type="button" data-testid="back" onClick={() => router.history.back()}>
          Back
        </button>
        <button type="button" data-testid="forward" onClick={() => router.history.forward()}>
          Forward
        </button>
        <code data-testid="location">{location.href}</code>
        <span className="meta" data-testid="pops">
          popstate {pops}
        </span>
        <span className="meta" data-testid="router-status">
          {status}
        </span>
      </div>
      <ol className="crumbs" data-testid="crumbs">
        {crumbs.map((crumb) => (
          <li key={crumb.id}>{crumb.label}</li>
        ))}
      </ol>
      <main className="page">
        <Outlet />
      </main>
    </div>
  );
}

function NotFound() {
  const location = useLocation();
  return (
    <section data-testid="page-not-found">
      <h1>Not found</h1>
      <p data-testid="not-found-path">No route matches {location.pathname}</p>
      <Link to="/" data-testid="not-found-home">
        Go home
      </Link>
    </section>
  );
}

const rootRoute = createRootRoute({
  component: Layout,
  notFoundComponent: NotFound,
  loader: () => ({ crumb: "Home" }),
});

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/",
  component: function Home() {
    return (
      <section data-testid="page-home">
        <h1>Home</h1>
        <p>Code-based routes, loaders and search params run in memory.</p>
        <Link
          className="jump"
          to="/projects/$projectId/tasks/$taskId"
          params={{ projectId: "borealis", taskId: "t3" }}
          hash="notes"
          data-testid="jump"
        >
          Jump to the Borealis sky map
        </Link>
      </section>
    );
  },
});

const projectsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "projects",
  loader: async () => ({ crumb: "Projects", projects: await listProjects() }),
  component: function Projects() {
    const { projects } = projectsRoute.useLoaderData();
    return (
      <section className="split" data-testid="page-projects">
        <aside className="sidebar">
          <h2>Projects</h2>
          <ul data-testid="project-list">
            {projects.map((project) => (
              <li key={project.id}>
                <Link
                  to="/projects/$projectId"
                  params={{ projectId: project.id }}
                  data-testid={`project-link-${project.id}`}
                >
                  {project.name}
                </Link>
                <span className="stars" data-testid={`project-stars-${project.id}`}>
                  {project.stars}
                </span>
              </li>
            ))}
          </ul>
        </aside>
        <div className="detail">
          <Outlet />
        </div>
      </section>
    );
  },
});

const projectsIndexRoute = createRoute({
  getParentRoute: () => projectsRoute,
  path: "/",
  component: function ProjectsIndex() {
    return (
      <div data-testid="projects-index">
        <p>Pick a project.</p>
        <Link to="/projects/$projectId" params={{ projectId: "ghost" }} data-testid="ghost-link">
          Open an archived project
        </Link>
      </div>
    );
  },
});

const projectRoute = createRoute({
  getParentRoute: () => projectsRoute,
  path: "$projectId",
  loader: async ({ params }) => {
    const project = await getProject(params.projectId);
    if (!project) throw notFound();
    return { crumb: project.name, project };
  },
  notFoundComponent: function ProjectNotFound() {
    const { projectId } = projectRoute.useParams();
    return (
      <div className="error" data-testid="project-error">
        No project named {projectId}
      </div>
    );
  },
  component: function ProjectPage() {
    const { project } = projectRoute.useLoaderData();
    const router = useRouter();
    const [starring, setStarring] = useState(false);
    return (
      <article data-testid="page-project" data-id={project.id}>
        <h2 data-testid="project-name">{project.name}</h2>
        <p>
          Owner <strong data-testid="project-owner">{project.owner}</strong>
        </p>
        <div className="star">
          <button
            type="button"
            data-testid="star"
            disabled={starring}
            onClick={async () => {
              setStarring(true);
              await starProject(project.id);
              await router.invalidate();
              setStarring(false);
            }}
          >
            Star
          </button>
          <span data-testid="stars" data-count={project.stars}>
            {project.stars} stars
          </span>
        </div>
        <ul className="tasks" data-testid="task-list">
          {project.tasks.map((task) => (
            <li key={task.id}>
              <Link
                to="/projects/$projectId/tasks/$taskId"
                params={{ projectId: project.id, taskId: task.id }}
                data-testid={`task-link-${task.id}`}
              >
                {task.title}
              </Link>
            </li>
          ))}
        </ul>
        <Outlet />
      </article>
    );
  },
});

const taskRoute = createRoute({
  getParentRoute: () => projectRoute,
  path: "tasks/$taskId",
  loader: async ({ params }) => {
    const project = await getProject(params.projectId);
    const task = project?.tasks.find((t) => t.id === params.taskId);
    if (!task) throw notFound();
    return { crumb: task.title, task };
  },
  component: function TaskPage() {
    const { task } = taskRoute.useLoaderData();
    const params = taskRoute.useParams();
    return (
      <div className="task" data-testid="page-task" data-id={task.id}>
        <h3 data-testid="task-title">{task.title}</h3>
        <p data-testid="task-params">
          {params.projectId} / {params.taskId}
        </p>
        <p id="notes" data-testid="task-status">
          {task.done ? "Done" : "Open"}
        </p>
      </div>
    );
  },
});

type SearchParams = { q: string; tag: "all" | "ui" | "data" | "infra"; sort: "asc" | "desc" };

const searchRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "search",
  validateSearch: (search: Record<string, unknown>): SearchParams => ({
    q: typeof search.q === "string" ? search.q : "",
    tag: ["ui", "data", "infra"].includes(search.tag as string) ? (search.tag as SearchParams["tag"]) : "all",
    sort: search.sort === "desc" ? "desc" : "asc",
  }),
  loader: () => ({ crumb: "Search" }),
  component: function Search() {
    const { q, tag, sort } = searchRoute.useSearch();
    const navigate = useNavigate({ from: searchRoute.fullPath });
    const results = catalog
      .filter((item) => (tag === "all" || item.tag === tag) && item.title.toLowerCase().includes(q.toLowerCase()))
      .sort((a, b) => (sort === "asc" ? 1 : -1) * a.title.localeCompare(b.title));
    const submit = (event: FormEvent<HTMLFormElement>) => {
      event.preventDefault();
      const form = new FormData(event.currentTarget);
      void navigate({
        search: (prev) => ({ ...prev, q: String(form.get("q") ?? ""), tag: String(form.get("tag")) as SearchParams["tag"] }),
      });
    };
    return (
      <section data-testid="page-search">
        <h1>Search</h1>
        <form className="search-form" onSubmit={submit} data-testid="search-form">
          <input key={`q-${q}`} name="q" defaultValue={q} placeholder="Filter" data-testid="search-q" />
          <select key={`tag-${tag}`} name="tag" defaultValue={tag} data-testid="search-tag">
            <option value="all">All</option>
            <option value="ui">UI</option>
            <option value="data">Data</option>
            <option value="infra">Infra</option>
          </select>
          <button type="submit" data-testid="search-submit">
            Search
          </button>
          <button
            type="button"
            data-testid="sort-toggle"
            onClick={() => void navigate({ search: (prev) => ({ ...prev, sort: prev.sort === "asc" ? "desc" : "asc" }) })}
          >
            Sort {sort === "asc" ? "Z-A" : "A-Z"}
          </button>
        </form>
        <ul className="results" data-testid="results">
          {results.map((item) => (
            <li key={item.id}>
              {item.title} <span className="tag">{item.tag}</span>
            </li>
          ))}
        </ul>
      </section>
    );
  },
});

const adminRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "admin",
  beforeLoad: () => {
    throw redirect({ to: "/search", search: { q: "r", tag: "all", sort: "desc" } });
  },
});

const routeTree = rootRoute.addChildren([
  indexRoute,
  projectsRoute.addChildren([projectsIndexRoute, projectRoute.addChildren([taskRoute])]),
  searchRoute,
  adminRoute,
]);

export const router = createRouter({ routeTree });

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
