// SPDX-License-Identifier: MIT
// apps/lib-formik: a Formik sign-up form. The script types into text,
// password and number inputs, leaves fields with Tab and clicks so
// field-level and form-level validators run on change and on blur, picks a
// select option that reveals another field, clicks a radio and checkboxes,
// submits an invalid form, submits through an async onSubmit that sets a
// server-side field error, submits again successfully and resets the form.
// Every checkpoint carries Formik's own state (values, errors, touched,
// submitCount, status) next to what the DOM shows.

import assert from "node:assert/strict";
import { createRecorder, selectOption, waitFor } from "../scripts/library-helpers.mjs";

function snapshot(driver) {
  return driver.eval(`(() => {
    const q = (s) => document.querySelector(s);
    const shownErrors = {};
    for (const el of document.querySelectorAll('[data-testid^="error-"]')) {
      const text = el.textContent.trim();
      if (text) shownErrors[el.getAttribute("data-testid").slice(6)] = text;
    }
    const fields = {};
    for (const el of document.querySelectorAll('[data-testid^="input-"], [data-testid^="contact-"]')) {
      fields[el.getAttribute("data-testid")] = el.type === "checkbox" || el.type === "radio" ? el.checked : el.value;
    }
    const submit = q('[data-testid="submit"]');
    return {
      formik: JSON.parse(q('[data-testid="formik-state"]').textContent),
      shownErrors,
      fields,
      invalid: Array.from(document.querySelectorAll('[aria-invalid="true"]'), (el) => el.getAttribute("data-testid")),
      submit: submit.textContent,
      submitDisabled: submit.disabled,
      attempts: q('[data-testid="submit-count"]').textContent,
      status: q('[data-testid="status"]')?.textContent ?? null,
      focused: document.activeElement?.getAttribute("data-testid") ?? null,
    };
  })()`);
}

const shown = (field, message) =>
  `document.querySelector('[data-testid="error-${field}"]')?.textContent === ${JSON.stringify(message)}`;
const cleared = (field) => `!document.querySelector('[data-testid="error-${field}"]')?.textContent`;

async function runFormikScript(driver, { screenshotDir = null } = {}) {
  const { record, snap, checkpoints, screenshots } = createRecorder(driver, { screenshotDir, snapshot, settle: true });
  const until = async (expr) => {
    await waitFor(driver, expr);
    await driver.waitForIdle();
  };
  // Deletes from the end: where a click puts the caret depends on glyph widths.
  const backspace = async (count) => {
    await driver.press("End");
    for (let i = 0; i < count; i++) await driver.press("Backspace");
  };

  await driver.waitForSelector('[data-testid="signup-form"]');
  await driver.waitForIdle();
  const initial = await record("initial");
  assert.equal(initial.formik.dirty, false);
  assert.deepEqual(initial.shownErrors, {});
  await snap("formik-initial");

  // Field-level validation on blur: Tab out of a one-letter name.
  await driver.click('[data-testid="input-name"]');
  await driver.type("A");
  await driver.press("Tab");
  await until(shown("name", "Name needs at least 2 letters"));
  const nameBlurred = await record("name-blurred");
  assert.equal(nameBlurred.focused, "input-email");
  assert.deepEqual(nameBlurred.formik.touched, { name: true });

  // Validation on change runs for untouched fields too, but only touched ones show.
  await driver.type("ada");
  await until(`document.querySelector('[data-testid="formik-state"]').textContent.includes("Email is not valid")`);
  const emailTyping = await record("email-typing");
  assert.equal(emailTyping.formik.errors.email, "Email is not valid");
  assert.equal(emailTyping.shownErrors.email, undefined);

  await driver.click('[data-testid="input-name"]');
  await driver.type("da");
  await until(`${cleared("name")} && ${shown("email", "Email is not valid")}`);
  const nameFixed = await record("name-fixed");
  assert.equal(nameFixed.fields["input-name"], "Ada");

  // Submitting touches every field and runs the form-level validate.
  await driver.click('[data-testid="submit"]');
  await until(shown("age", "Age is required"));
  const invalid = await record("submit-invalid");
  assert.equal(invalid.formik.submitCount, 1);
  assert.deepEqual(invalid.shownErrors, {
    email: "Email is not valid",
    password: "Use 8 or more characters",
    age: "Age is required",
    terms: "Accept the terms to continue",
  });
  await snap("formik-errors");

  await driver.click('[data-testid="input-email"]');
  await backspace(3);
  await driver.type("taken@example.com");
  await until(cleared("email"));

  await driver.click('[data-testid="input-password"]');
  await driver.type("longpass");
  await until(shown("password", "Add a digit"));
  const needsDigit = await record("password-needs-digit");
  assert.equal(needsDigit.formik.errors.confirm, "Passwords do not match");
  await driver.type("1");
  await driver.press("Tab");
  await driver.type("longpass2");
  await driver.press("Tab");
  await until(`${cleared("password")} && ${shown("confirm", "Passwords do not match")}`);
  const mismatch = await record("confirm-mismatch");
  assert.equal(mismatch.focused, "input-age");

  await driver.click('[data-testid="input-confirm"]');
  await backspace(1);
  await driver.type("1");
  await driver.click('[data-testid="input-age"]');
  await driver.type("17");
  await driver.press("Tab");
  await until(`${cleared("confirm")} && ${shown("age", "You must be 18 or older")}`);
  const young = await record("age-too-young");
  assert.equal(young.fields["input-age"], "17");

  await driver.click('[data-testid="input-age"]');
  await backspace(2);
  await driver.type("42");
  await until(cleared("age"));

  // A select option that reveals a conditional field with its own rule.
  await selectOption(driver, '[data-testid="input-plan"]', "team");
  await until(`document.querySelector('[data-testid="input-seats"]')`);
  await driver.click('[data-testid="input-seats"]');
  await driver.type("1");
  await driver.press("Tab");
  await until(shown("seats", "Teams need 2 or more seats"));
  const seats = await record("team-seats");
  assert.equal(seats.formik.values.plan, "team");

  await driver.click('[data-testid="input-seats"]');
  await backspace(1);
  await driver.type("5");
  await driver.click('[data-testid="contact-phone"]');
  await driver.click('[data-testid="input-terms"]');
  await driver.click('[data-testid="input-newsletter"]');
  await until(`${cleared("seats")} && ${cleared("terms")}`);
  const filled = await record("filled");
  assert.deepEqual(filled.formik.errors, {});
  assert.equal(filled.formik.values.contact, "phone");
  assert.equal(filled.formik.values.newsletter, false);

  // The async onSubmit rejects the address with a field error and a status.
  await driver.click('[data-testid="submit"]');
  await until(
    `${shown("email", "That email is already registered")} && document.querySelector('[data-testid="submit"]').textContent === "Sign up"`,
  );
  const serverError = await record("server-error");
  assert.equal(serverError.status, "Fix the errors and try again");
  assert.equal(serverError.formik.submitCount, 2);

  await driver.click('[data-testid="input-email"]');
  await backspace("taken@example.com".length);
  await driver.type("ada@example.com");
  await until(cleared("email"));
  await driver.click('[data-testid="submit"]');
  await until(`document.querySelector('[data-testid="status"]')?.textContent.startsWith("Welcome")`);
  await until(`document.querySelector('[data-testid="submit"]').textContent === "Sign up"`);
  const submitted = await record("submitted");
  assert.equal(submitted.status, "Welcome, Ada (team x5, by phone)");
  assert.equal(submitted.formik.submitCount, 3);
  await snap("formik-submitted");

  // <button type="reset"> resets values, errors, touched, status and the count.
  await driver.click('[data-testid="reset"]');
  await until(`document.querySelector('[data-testid="input-name"]').value === "" && !document.querySelector('[data-testid="status"]')`);
  const reset = await record("reset");
  assert.equal(reset.formik.submitCount, 0);
  assert.equal(reset.formik.dirty, false);
  assert.equal(reset.fields["input-newsletter"], true);
  assert.equal(reset.fields["input-seats"], undefined);

  return { checkpoints, screenshots };
}

export default {
  name: "lib-formik",
  dir: "apps/lib-formik",
  libraries: ["formik"],
  script: runFormikScript,
};
