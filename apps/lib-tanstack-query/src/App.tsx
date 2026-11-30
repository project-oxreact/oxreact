// SPDX-License-Identifier: MIT
import {
  QueryClient,
  QueryClientProvider,
  queryOptions,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { createPost, fetchPost, fetchPosts, type Post } from "./api";
import { NetworkPanel } from "./network";

// Queries keep TanStack Query's defaults (stale at once, refetched on mount
// and when the window becomes visible); only retries are off, so a failure
// shows at once.
const queryClient = new QueryClient({
  defaultOptions: {
    queries: { retry: false },
    mutations: { retry: false },
  },
});

const postsQuery = queryOptions({ queryKey: ["posts"], queryFn: fetchPosts });

/** Derived data: posts per tag, as "bug 1 · docs 1 · release 2". */
function tagCounts(posts: Post[]): string {
  const counts = new Map<string, number>();
  for (const post of posts) counts.set(post.tag, (counts.get(post.tag) ?? 0) + 1);
  return [...counts]
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([tag, count]) => `${tag} ${count}`)
    .join(" · ");
}

function Posts({ selected, onSelect }: { selected: number | null; onSelect: (id: number) => void }) {
  const posts = useQuery(postsQuery);
  const tags = useQuery({ ...postsQuery, select: tagCounts });
  const client = useQueryClient();
  const [title, setTitle] = useState("");
  const addPost = useMutation({
    mutationFn: createPost,
    onSuccess: async () => {
      setTitle("");
      await client.invalidateQueries({ queryKey: postsQuery.queryKey });
    },
  });

  function submit(event: FormEvent) {
    event.preventDefault();
    if (title.trim() !== "") addPost.mutate(title);
  }

  return (
    <section className="panel">
      <h2 className="panel-title">Posts</h2>
      <div
        className="status"
        data-testid="posts-status"
        data-status={posts.status}
        data-fetch={posts.fetchStatus}
      >
        posts: {posts.status} · {posts.fetchStatus}
      </div>
      {posts.isPending ? (
        <p className="placeholder" data-testid="posts-loading">
          Loading posts…
        </p>
      ) : posts.isError ? (
        <p data-testid="posts-error">{posts.error.message}</p>
      ) : (
        <ul className="list">
          {posts.data.map((post) => (
            <li key={post.id}>
              <button
                type="button"
                className={post.id === selected ? "row selected" : "row"}
                data-testid="post-item"
                data-id={post.id}
                aria-pressed={post.id === selected}
                onClick={() => onSelect(post.id)}
              >
                <span>{post.title}</span>
                <span className="tag">{post.tag}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="summary" data-testid="tag-counts">
        {tags.data ?? "No tags yet"}
      </div>
      <form className="form" onSubmit={submit}>
        <input
          className="input"
          data-testid="new-title"
          placeholder="New post title"
          value={title}
          disabled={addPost.isPending}
          onChange={(event) => setTitle(event.target.value)}
        />
        <button type="submit" className="btn" data-testid="add" disabled={addPost.isPending}>
          {addPost.isPending ? "Saving…" : "Add"}
        </button>
      </form>
      <div className="status summary" data-testid="mutation-status" data-status={addPost.status}>
        mutation: {addPost.status}
      </div>
    </section>
  );
}

function Detail({ id }: { id: number | null }) {
  const detail = useQuery({
    queryKey: ["post", id],
    queryFn: () => fetchPost(id!),
    enabled: id !== null,
  });
  return (
    <section className="panel">
      <h2 className="panel-title">Detail</h2>
      <div
        className="status"
        data-testid="detail-status"
        data-status={detail.status}
        data-fetch={detail.fetchStatus}
      >
        detail: {detail.status} · {detail.fetchStatus}
      </div>
      {id === null ? (
        <p className="placeholder">Select a post.</p>
      ) : detail.isPending ? (
        <p className="placeholder" data-testid="detail-loading">
          Loading post {id}…
        </p>
      ) : detail.isError ? (
        <p data-testid="detail-error">{detail.error.message}</p>
      ) : (
        <article data-testid="detail" data-id={detail.data.id}>
          <h3 className="detail-title">{detail.data.title}</h3>
          <div className="detail-meta">
            #{detail.data.id} by {detail.data.author}
          </div>
          <p className="detail-body">{detail.data.body}</p>
        </article>
      )}
    </section>
  );
}

export function App() {
  const [selected, setSelected] = useState<number | null>(null);
  return (
    <QueryClientProvider client={queryClient}>
      <main className="app">
        <header className="header">
          <h1 className="title">TanStack Query</h1>
          <span className="subtitle">queries, cache, mutations, refetch on focus</span>
        </header>
        <div className="panels">
          <Posts selected={selected} onSelect={setSelected} />
          <Detail id={selected} />
        </div>
        <NetworkPanel />
      </main>
    </QueryClientProvider>
  );
}
