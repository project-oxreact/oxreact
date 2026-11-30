// SPDX-License-Identifier: MIT
// One Redux store: a Redux Toolkit slice with an entity adapter and two
// async thunks, a hand-written reducer combined with Redux's own
// combineReducers, memoized selectors, and an RTK Query API over fetch.

import {
  configureStore,
  createAsyncThunk,
  createEntityAdapter,
  createSelector,
  createSlice,
  isAnyOf,
  type PayloadAction,
} from "@reduxjs/toolkit";
import { createApi, fetchBaseQuery, setupListeners } from "@reduxjs/toolkit/query/react";
import { useDispatch, useSelector } from "react-redux";
import { combineReducers, type UnknownAction } from "redux";
import { getJson, request } from "./network";

export type Task = { id: number; title: string; done: boolean };
export type Project = { id: number; name: string; open: number };
export type Filter = "all" | "active" | "done";
type ImportFile = { tasks?: Array<{ title: string; done: boolean }>; error?: string };
type ImportStatus = "idle" | "loading" | "loaded" | "failed";

function importThunk(type: string, path: string) {
  return createAsyncThunk<Array<{ title: string; done: boolean }>, void, { rejectValue: string }>(
    type,
    async (_, { rejectWithValue }) => {
      const file = await getJson<ImportFile>(path);
      if (file.error !== undefined) return rejectWithValue(file.error);
      return file.tasks ?? [];
    },
  );
}

export const importSamples = importThunk("tasks/importSamples", "/api/tasks.json");
export const importBroken = importThunk("tasks/importBroken", "/api/tasks-broken.json");

const tasksAdapter = createEntityAdapter<Task>();

const tasksSlice = createSlice({
  name: "tasks",
  initialState: tasksAdapter.getInitialState({
    nextId: 1,
    importStatus: "idle" as ImportStatus,
    importMessage: "",
  }),
  reducers: {
    added(state, action: PayloadAction<string>) {
      tasksAdapter.addOne(state, { id: state.nextId++, title: action.payload, done: false });
    },
    toggled(state, action: PayloadAction<number>) {
      const task = state.entities[action.payload];
      if (task) task.done = !task.done;
    },
    removed(state, action: PayloadAction<number>) {
      tasksAdapter.removeOne(state, action.payload);
    },
  },
  extraReducers: (builder) => {
    builder
      .addMatcher(isAnyOf(importSamples.pending, importBroken.pending), (state) => {
        state.importStatus = "loading";
        state.importMessage = "";
      })
      .addMatcher(isAnyOf(importSamples.fulfilled, importBroken.fulfilled), (state, action) => {
        for (const task of action.payload) {
          tasksAdapter.addOne(state, { id: state.nextId++, ...task });
        }
        state.importStatus = "loaded";
        state.importMessage = `Imported ${action.payload.length} tasks`;
      })
      .addMatcher(isAnyOf(importSamples.rejected, importBroken.rejected), (state, action) => {
        state.importStatus = "failed";
        state.importMessage = action.payload ?? action.error.message ?? "Import failed";
      });
  },
});

export const { added, toggled, removed } = tasksSlice.actions;

// A plain Redux reducer and action creator, without Redux Toolkit.
export const setFilter = (filter: Filter) => ({ type: "filter/set", payload: filter });

function filterReducer(state: Filter = "all", action: UnknownAction): Filter {
  return action.type === "filter/set" ? (action.payload as Filter) : state;
}

/** The last five task and filter actions, thunk lifecycle actions included. */
function logReducer(state: string[] = [], action: UnknownAction): string[] {
  return /^(tasks|filter)\//.test(action.type) ? [...state, action.type].slice(-5) : state;
}

/** fetch, counted and held by the app's network layer. */
async function networkFetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
  const req = new Request(input, init);
  await request(`${req.method} ${new URL(req.url).pathname}`);
  return fetch(req);
}

export const projectsApi = createApi({
  reducerPath: "projectsApi",
  // A relative base URL: the same request works from a static server and a pack.
  baseQuery: fetchBaseQuery({ baseUrl: "./api", fetchFn: networkFetch }),
  refetchOnFocus: true,
  endpoints: (build) => ({
    projects: build.query<Project[], void>({ query: () => "projects.json" }),
  }),
});

export const { useProjectsQuery } = projectsApi;

const reducer = combineReducers({
  tasks: tasksSlice.reducer,
  filter: filterReducer,
  log: logReducer,
  [projectsApi.reducerPath]: projectsApi.reducer,
});

export const store = configureStore({
  reducer,
  middleware: (getDefaultMiddleware) => getDefaultMiddleware().concat(projectsApi.middleware),
});

// Refetch on window focus and visibility, as RTK Query documents.
setupListeners(store.dispatch);

export type RootState = ReturnType<typeof reducer>;
export type AppDispatch = typeof store.dispatch;
export const useAppDispatch = useDispatch.withTypes<AppDispatch>();
export const useAppSelector = useSelector.withTypes<RootState>();

const { selectAll: selectTasks } = tasksAdapter.getSelectors((state: RootState) => state.tasks);
export const selectFilter = (state: RootState) => state.filter;

export const selectVisibleTasks = createSelector([selectTasks, selectFilter], (tasks, filter) =>
  filter === "all" ? tasks : tasks.filter((task) => task.done === (filter === "done")),
);

export const selectCounts = createSelector([selectTasks], (tasks) => {
  const done = tasks.filter((task) => task.done).length;
  return { open: tasks.length - done, done };
});
