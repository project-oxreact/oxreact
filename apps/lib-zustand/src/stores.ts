// SPDX-License-Identifier: MIT
// Two Zustand stores: a vanilla catalog store read with useStore, and a cart
// hook store with the persist (localStorage) and subscribeWithSelector
// middleware, async actions and derived selectors.

import { create, useStore } from "zustand";
import { createJSONStorage, persist, subscribeWithSelector } from "zustand/middleware";
import { createStore } from "zustand/vanilla";
import { getJson, request } from "./network";

export type Product = { id: string; name: string; price: number };

type CatalogState = {
  status: "idle" | "loading" | "ready" | "failed";
  products: Product[];
  loads: number;
  load: () => Promise<void>;
};

export const catalogStore = createStore<CatalogState>()((set, get) => ({
  status: "idle",
  products: [],
  loads: 0,
  async load() {
    set({ status: "loading", loads: get().loads + 1 });
    try {
      const products = await getJson<Product[]>("/api/catalog.json");
      set({ status: "ready", products });
    } catch {
      set({ status: "failed" });
    }
  },
}));

export function useCatalog<T>(selector: (state: CatalogState) => T): T {
  return useStore(catalogStore, selector);
}

type CartState = {
  items: Record<string, number>;
  coupon: string;
  checkout: "idle" | "submitting" | "done";
  orders: number;
  lastOrder: string;
  add: (id: string) => void;
  remove: (id: string) => void;
  setCoupon: (coupon: string) => void;
  submit: (summary: string) => Promise<void>;
};

export const useCart = create<CartState>()(
  subscribeWithSelector(
    persist(
      (set, get) => ({
        items: {},
        coupon: "",
        checkout: "idle",
        orders: 0,
        lastOrder: "",
        add: (id) => set((state) => ({ items: { ...state.items, [id]: (state.items[id] ?? 0) + 1 } })),
        remove: (id) =>
          set((state) => {
            const items = { ...state.items };
            if (items[id] > 1) items[id] -= 1;
            else delete items[id];
            return { items };
          }),
        setCoupon: (coupon) => set({ coupon }),
        async submit(summary) {
          set({ checkout: "submitting" });
          await request("POST /api/orders");
          const orders = get().orders + 1;
          set({ checkout: "done", orders, items: {}, coupon: "", lastOrder: `Order ${orders}: ${summary}` });
        },
      }),
      {
        name: "demo-cart",
        storage: createJSONStorage(() => localStorage),
        partialize: (state) => ({ items: state.items, coupon: state.coupon }),
      },
    ),
  ),
);

// Derived state, as selectors.
export const selectItemCount = (state: CartState) =>
  Object.values(state.items).reduce((sum, quantity) => sum + quantity, 0);
export const selectDiscountRate = (state: CartState) =>
  state.coupon.trim().toUpperCase() === "SAVE10" ? 10 : 0;

/** Cents as dollars, without Intl, so the text is the same everywhere. */
export function money(cents: number): string {
  return `$${Math.floor(cents / 100)}.${String(cents % 100).padStart(2, "0")}`;
}

// A transient subscription outside React: the document title follows the
// item count.
useCart.subscribe(
  selectItemCount,
  (count) => {
    document.title = `Cart (${count})`;
  },
  { fireImmediately: true },
);
