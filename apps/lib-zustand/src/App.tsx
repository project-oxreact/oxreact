// SPDX-License-Identifier: MIT
import { useEffect } from "react";
import { useShallow } from "zustand/react/shallow";
import { NetworkPanel } from "./network";
import { money, selectDiscountRate, selectItemCount, useCart, useCatalog } from "./stores";

function Catalog() {
  const { status, products, loads, load } = useCatalog(
    useShallow((state) => ({
      status: state.status,
      products: state.products,
      loads: state.loads,
      load: state.load,
    })),
  );
  const add = useCart((state) => state.add);

  useEffect(() => {
    void load();
  }, [load]);

  return (
    <section className="panel">
      <h2 className="panel-title">Catalog</h2>
      <div className="status" data-testid="catalog-status" data-state={status}>
        catalog: {status} · load {loads}
      </div>
      {products.length === 0 ? (
        <p className="placeholder">Loading the catalog…</p>
      ) : (
        <ul className="list">
          {products.map((product) => (
            <li key={product.id} className="item" data-testid="product" data-id={product.id}>
              <span className="grow">{product.name}</span>
              <span className="price">{money(product.price)}</span>
              <button type="button" className="small" data-testid="add" onClick={() => add(product.id)}>
                Add
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="actions">
        <button
          type="button"
          className="btn secondary"
          data-testid="reload"
          disabled={status === "loading"}
          onClick={() => void load()}
        >
          Reload catalog
        </button>
      </div>
    </section>
  );
}

function Cart() {
  const products = useCatalog((state) => state.products);
  const items = useCart((state) => state.items);
  const count = useCart(selectItemCount);
  const rate = useCart(selectDiscountRate);
  const { coupon, checkout, lastOrder, add, remove, setCoupon, submit } = useCart(
    useShallow((state) => ({
      coupon: state.coupon,
      checkout: state.checkout,
      lastOrder: state.lastOrder,
      add: state.add,
      remove: state.remove,
      setCoupon: state.setCoupon,
      submit: state.submit,
    })),
  );
  const lines = products
    .filter((product) => items[product.id] !== undefined)
    .map((product) => ({ ...product, quantity: items[product.id] }));
  const subtotal = lines.reduce((sum, line) => sum + line.price * line.quantity, 0);
  const discount = Math.round((subtotal * rate) / 100);
  const total = subtotal - discount;

  return (
    <section className="panel">
      <h2 className="panel-title">Cart</h2>
      <div className="status" data-testid="cart-status" data-count={count}>
        {count} {count === 1 ? "item" : "items"}
      </div>
      {lines.length === 0 ? (
        <p className="placeholder">The cart is empty.</p>
      ) : (
        <ul className="list">
          {lines.map((line) => (
            <li key={line.id} className="item" data-testid="cart-line" data-id={line.id}>
              <span className="grow">{line.name}</span>
              <button type="button" className="small" data-testid="less" aria-label={`One less ${line.name}`} onClick={() => remove(line.id)}>
                −
              </button>
              <span className="quantity">{line.quantity}</span>
              <button type="button" className="small" data-testid="more" aria-label={`One more ${line.name}`} onClick={() => add(line.id)}>
                +
              </button>
              <span className="price">{money(line.price * line.quantity)}</span>
            </li>
          ))}
        </ul>
      )}
      <div className="form">
        <input
          className="input"
          data-testid="coupon"
          placeholder="Coupon code"
          value={coupon}
          onChange={(event) => setCoupon(event.target.value)}
        />
      </div>
      <dl className="fields totals" data-testid="totals">
        <dt>Subtotal</dt>
        <dd>{money(subtotal)}</dd>
        <dt>Discount</dt>
        <dd data-testid="discount" data-rate={rate}>
          {rate === 0 ? "none" : `${rate}% (${money(discount)})`}
        </dd>
        <dt>Total</dt>
        <dd data-testid="total">{money(total)}</dd>
      </dl>
      <div className="actions">
        <button
          type="button"
          className="btn"
          data-testid="checkout"
          data-state={checkout}
          disabled={count === 0 || checkout === "submitting"}
          onClick={() => void submit(`${count} items, ${money(total)}`)}
        >
          {checkout === "submitting" ? "Placing order…" : "Check out"}
        </button>
      </div>
      <div className="summary" data-testid="last-order">
        {lastOrder === "" ? "No orders yet." : lastOrder}
      </div>
    </section>
  );
}

export function App() {
  return (
    <main className="app">
      <header className="header">
        <h1 className="title" data-testid="title">
          Zustand
        </h1>
        <span className="subtitle">stores, selectors, middleware, async actions</span>
      </header>
      <div className="panels">
        <Catalog />
        <Cart />
      </div>
      <NetworkPanel />
    </main>
  );
}
