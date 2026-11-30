// SPDX-License-Identifier: MIT
// React Router in data mode: createBrowserRouter with nested routes, loaders,
// actions, a fetcher, search params, error elements and a not-found route.

import { useEffect, useState } from "react";
import {
  Form,
  Link,
  NavLink,
  Outlet,
  createBrowserRouter,
  data,
  isRouteErrorResponse,
  redirect,
  useFetcher,
  useLoaderData,
  useLocation,
  useMatches,
  useNavigate,
  useNavigation,
  useParams,
  useRouteError,
  useSearchParams,
} from "react-router";
import type { ActionFunctionArgs, LoaderFunctionArgs, UIMatch } from "react-router";
import {
  catalog,
  getProject,
  getSettings,
  listProjects,
  saveSettings,
  starProject,
} from "./data";
import type { Settings } from "./data";

type Crumb = { crumb: (data: unknown) => string };

function Layout() {
  const location = useLocation();
  const navigate = useNavigate();
  const navigation = useNavigation();
  const matches = useMatches() as UIMatch<unknown, Crumb | undefined>[];
  const [pops, setPops] = useState(0);

  useEffect(() => {
    const onPopState = () => setPops((n) => n + 1);
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  const crumbs = matches
    .filter((match) => match.handle?.crumb)
    .map((match) => ({ id: match.id, label: match.handle!.crumb(match.data) }));

  return (
    <div className="shell">
      <header className="bar">
        <span className="brand">Acme Routes</span>
        <nav className="nav">
          <NavLink to="/" end data-testid="nav-home">
            Home
          </NavLink>
          <NavLink to="/projects" data-testid="nav-projects">
            Projects
          </NavLink>
          <NavLink to="/search" data-testid="nav-search">
            Search
          </NavLink>
          <NavLink to="/settings" data-testid="nav-settings">
            Settings
          </NavLink>
          <Link to="/nowhere/at-all?from=nav" data-testid="nav-missing">
            Broken link
          </Link>
        </nav>
      </header>
      <div className="toolbar">
        <button type="button" data-testid="back" onClick={() => navigate(-1)}>
          Back
        </button>
        <button type="button" data-testid="forward" onClick={() => navigate(1)}>
          Forward
        </button>
        <code data-testid="location">
          {location.pathname}
          {location.search}
          {location.hash}
        </code>
        <span className="meta" data-testid="pops">
          popstate {pops}
        </span>
        <span className="meta" data-testid="nav-state">
          {navigation.state}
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

function Home() {
  return (
    <section data-testid="page-home">
      <h1>Home</h1>
      <p>Routes, loaders and actions run in memory.</p>
      <Link className="jump" to="/projects/borealis/tasks/t3#notes" data-testid="jump">
        Jump to the Borealis sky map
      </Link>
    </section>
  );
}

async function projectsLoader() {
  return { projects: await listProjects() };
}

function Projects() {
  const { projects } = useLoaderData<typeof projectsLoader>();
  return (
    <section className="split" data-testid="page-projects">
      <aside className="sidebar">
        <h2>Projects</h2>
        <ul data-testid="project-list">
          {projects.map((project) => (
            <li key={project.id}>
              <NavLink to={project.id} data-testid={`project-link-${project.id}`}>
                {project.name}
              </NavLink>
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
}

function ProjectsIndex() {
  return (
    <div data-testid="projects-index">
      <p>Pick a project.</p>
      <Link to="ghost" data-testid="ghost-link">
        Open an archived project
      </Link>
    </div>
  );
}

async function projectLoader({ params }: LoaderFunctionArgs) {
  const project = await getProject(params.projectId!);
  if (!project) throw data(`No project named ${params.projectId}`, { status: 404 });
  return { project };
}

async function projectAction({ params }: ActionFunctionArgs) {
  return { stars: await starProject(params.projectId!) };
}

function ProjectPage() {
  const { project } = useLoaderData<typeof projectLoader>();
  const fetcher = useFetcher<typeof projectAction>();
  return (
    <article data-testid="page-project" data-id={project.id}>
      <h2 data-testid="project-name">{project.name}</h2>
      <p>
        Owner <strong data-testid="project-owner">{project.owner}</strong>
      </p>
      <fetcher.Form method="post" className="star">
        <button type="submit" data-testid="star">
          Star
        </button>
        <span data-testid="stars" data-count={project.stars}>
          {project.stars} stars
        </span>
        <span className="meta" data-testid="fetcher-state">
          {fetcher.state}
        </span>
      </fetcher.Form>
      <ul className="tasks" data-testid="task-list">
        {project.tasks.map((task) => (
          <li key={task.id}>
            <NavLink to={`tasks/${task.id}`} data-testid={`task-link-${task.id}`}>
              {task.title}
            </NavLink>
          </li>
        ))}
      </ul>
      <Outlet />
    </article>
  );
}

function ProjectError() {
  const error = useRouteError();
  const { projectId } = useParams();
  const message = isRouteErrorResponse(error) ? `${error.status}: ${error.data}` : "Unexpected error";
  return (
    <div className="error" data-testid="project-error" data-id={projectId}>
      {message}
    </div>
  );
}

async function taskLoader({ params }: LoaderFunctionArgs) {
  const project = await getProject(params.projectId!);
  const task = project?.tasks.find((t) => t.id === params.taskId);
  if (!task) throw data(`No task ${params.taskId}`, { status: 404 });
  return { task };
}

function TaskPage() {
  const { task } = useLoaderData<typeof taskLoader>();
  const params = useParams();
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
}

function Search() {
  const [params, setParams] = useSearchParams();
  const q = params.get("q") ?? "";
  const tag = params.get("tag") ?? "all";
  const sort = params.get("sort") ?? "asc";
  const results = catalog
    .filter((item) => (tag === "all" || item.tag === tag) && item.title.toLowerCase().includes(q.toLowerCase()))
    .sort((a, b) => (sort === "asc" ? 1 : -1) * a.title.localeCompare(b.title));
  return (
    <section data-testid="page-search">
      <h1>Search</h1>
      <Form method="get" className="search-form" data-testid="search-form">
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
          onClick={() =>
            setParams((prev) => {
              const next = new URLSearchParams(prev);
              next.set("sort", sort === "asc" ? "desc" : "asc");
              return next;
            })
          }
        >
          Sort {sort === "asc" ? "Z-A" : "A-Z"}
        </button>
      </Form>
      <ul className="results" data-testid="results">
        {results.map((item) => (
          <li key={item.id}>
            {item.title} <span className="tag">{item.tag}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}

async function settingsLoader() {
  return { settings: await getSettings() };
}

async function settingsAction({ request }: ActionFunctionArgs) {
  const form = await request.formData();
  await saveSettings({
    theme: form.get("theme") === "dark" ? "dark" : "light",
    notifications: form.get("notifications") === "on",
    digest: String(form.get("digest") ?? "weekly") as Settings["digest"],
  });
  return redirect("/settings?saved=1");
}

function SettingsPage() {
  const { settings } = useLoaderData<typeof settingsLoader>();
  const [params] = useSearchParams();
  return (
    <section data-testid="page-settings">
      <h1>Settings</h1>
      {params.get("saved") ? (
        <p className="saved" data-testid="saved">
          Saved
        </p>
      ) : null}
      <Form method="post" className="settings-form" data-testid="settings-form">
        <fieldset>
          <legend>Theme</legend>
          <label>
            <input type="radio" name="theme" value="light" defaultChecked={settings.theme === "light"} data-testid="theme-light" />
            Light
          </label>
          <label>
            <input type="radio" name="theme" value="dark" defaultChecked={settings.theme === "dark"} data-testid="theme-dark" />
            Dark
          </label>
        </fieldset>
        <label>
          <input type="checkbox" name="notifications" defaultChecked={settings.notifications} data-testid="notifications" />
          Notifications
        </label>
        <label>
          Digest{" "}
          <select name="digest" defaultValue={settings.digest} data-testid="digest">
            <option value="daily">Daily</option>
            <option value="weekly">Weekly</option>
            <option value="never">Never</option>
          </select>
        </label>
        <button type="submit" data-testid="save">
          Save
        </button>
      </Form>
      <p data-testid="settings-summary">
        {settings.theme} / {settings.notifications ? "on" : "off"} / {settings.digest}
      </p>
    </section>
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

function RootError() {
  const error = useRouteError();
  return <p data-testid="root-error">{error instanceof Error ? error.message : "Unexpected error"}</p>;
}

export const router = createBrowserRouter([
  {
    path: "/",
    element: <Layout />,
    errorElement: <RootError />,
    handle: { crumb: () => "Home" },
    children: [
      { index: true, element: <Home /> },
      {
        path: "projects",
        loader: projectsLoader,
        element: <Projects />,
        handle: { crumb: () => "Projects" },
        children: [
          { index: true, element: <ProjectsIndex /> },
          {
            path: ":projectId",
            loader: projectLoader,
            action: projectAction,
            element: <ProjectPage />,
            errorElement: <ProjectError />,
            handle: {
              crumb: (loaded: unknown) =>
                (loaded as Awaited<ReturnType<typeof projectLoader>> | undefined)?.project.name ?? "Unknown",
            },
            children: [
              {
                path: "tasks/:taskId",
                loader: taskLoader,
                element: <TaskPage />,
                handle: {
                  crumb: (loaded: unknown) =>
                    (loaded as Awaited<ReturnType<typeof taskLoader>> | undefined)?.task.title ?? "Unknown",
                },
              },
            ],
          },
        ],
      },
      { path: "search", element: <Search />, handle: { crumb: () => "Search" } },
      {
        path: "settings",
        loader: settingsLoader,
        action: settingsAction,
        element: <SettingsPage />,
        handle: { crumb: () => "Settings" },
      },
      { path: "*", element: <NotFound /> },
    ],
  },
]);
