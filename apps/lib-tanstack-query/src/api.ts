// SPDX-License-Identifier: MIT
// The app's backend. Reads fetch the static JSON under public/api. The pack
// serves files for GET only, so writes are kept in memory here and merged
// into later reads, as a server would.

import { getJson, request } from "./network";

export type Post = { id: number; title: string; tag: string };
export type PostDetail = { id: number; title: string; author: string; body: string };

const created: Post[] = [];

export async function fetchPosts(): Promise<Post[]> {
  const posts = await getJson<Post[]>("/api/posts.json");
  return [...posts, ...created];
}

export function fetchPost(id: number): Promise<PostDetail> {
  return getJson<PostDetail>(`/api/posts/${id}.json`);
}

export async function createPost(title: string): Promise<Post> {
  await request("POST /api/posts");
  const post = { id: 5 + created.length, title: title.trim(), tag: "docs" };
  created.push(post);
  return post;
}
