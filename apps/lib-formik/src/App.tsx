// SPDX-License-Identifier: MIT
// A Formik sign-up form: field-level validators on <Field>, a form-level
// validate function, a custom useField input, checkbox, radio and select
// fields, a conditional field, an async onSubmit that reports a server-side
// field error, and a reset button.

import { ErrorMessage, Field, Form, Formik, useField, useFormikContext } from "formik";
import type { FormikErrors, FormikHelpers } from "formik";

type Values = {
  name: string;
  email: string;
  password: string;
  confirm: string;
  age: string;
  plan: "basic" | "pro" | "team";
  seats: string;
  contact: "email" | "phone";
  terms: boolean;
  newsletter: boolean;
};

const initialValues: Values = {
  name: "",
  email: "",
  password: "",
  confirm: "",
  age: "",
  plan: "basic",
  seats: "",
  contact: "email",
  terms: false,
  newsletter: true,
};

function validateName(value: string): string | undefined {
  if (!value) return "Name is required";
  if (value.trim().length < 2) return "Name needs at least 2 letters";
  return undefined;
}

function validateEmail(value: string): string | undefined {
  if (!value) return "Email is required";
  if (!/^[^@\s]+@[^@\s]+\.[a-z]{2,}$/i.test(value)) return "Email is not valid";
  return undefined;
}

function validate(values: Values): FormikErrors<Values> {
  const errors: FormikErrors<Values> = {};
  if (values.password.length < 8) errors.password = "Use 8 or more characters";
  else if (!/\d/.test(values.password)) errors.password = "Add a digit";
  if (values.confirm !== values.password) errors.confirm = "Passwords do not match";
  const age = Number(values.age);
  if (values.age === "") errors.age = "Age is required";
  else if (!Number.isInteger(age) || age < 18) errors.age = "You must be 18 or older";
  if (values.plan === "team" && !(Number(values.seats) >= 2)) errors.seats = "Teams need 2 or more seats";
  if (!values.terms) errors.terms = "Accept the terms to continue";
  return errors;
}

const delay = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

async function onSubmit(values: Values, helpers: FormikHelpers<Values>) {
  await delay(30);
  if (values.email === "taken@example.com") {
    helpers.setFieldError("email", "That email is already registered");
    helpers.setStatus({ kind: "error", text: "Fix the errors and try again" });
    return;
  }
  helpers.setStatus({
    kind: "ok",
    text: `Welcome, ${values.name} (${values.plan}${values.plan === "team" ? ` x${values.seats}` : ""}, by ${values.contact})`,
  });
}

function TextInput({ label, ...props }: { label: string; name: string; type?: string; validate?: (value: string) => string | undefined }) {
  const [field, meta] = useField(props);
  const invalid = meta.touched && meta.error ? true : undefined;
  return (
    <label className="row">
      <span className="label">{label}</span>
      <input {...field} type={props.type ?? "text"} className={invalid ? "invalid" : undefined} aria-invalid={invalid} data-testid={`input-${props.name}`} />
      <span className="error" data-testid={`error-${props.name}`}>
        {meta.touched && meta.error ? meta.error : ""}
      </span>
    </label>
  );
}

function StatePanel() {
  const { values, errors, touched, isValid, dirty, submitCount, isSubmitting, status } = useFormikContext<Values>();
  return (
    <output hidden data-testid="formik-state">
      {JSON.stringify({ values, errors, touched, isValid, dirty, submitCount, isSubmitting, status: status ?? null })}
    </output>
  );
}

export function App() {
  return (
    <main className="shell">
      <h1>Create an account</h1>
      <Formik initialValues={initialValues} validate={validate} onSubmit={onSubmit}>
        {({ values, status, isSubmitting, submitCount }) => (
          <Form className="card" data-testid="signup-form">
            <TextInput label="Name" name="name" validate={validateName} />
            <label className="row">
              <span className="label">Email</span>
              <Field name="email" validate={validateEmail} data-testid="input-email" />
              <ErrorMessage name="email">
                {(message) => (
                  <span className="error" data-testid="error-email">
                    {message}
                  </span>
                )}
              </ErrorMessage>
            </label>
            <TextInput label="Password" name="password" type="password" />
            <TextInput label="Confirm" name="confirm" type="password" />
            <TextInput label="Age" name="age" type="number" />
            <label className="row">
              <span className="label">Plan</span>
              <Field as="select" name="plan" data-testid="input-plan">
                <option value="basic">Basic</option>
                <option value="pro">Pro</option>
                <option value="team">Team</option>
              </Field>
              <span className="error" />
            </label>
            {values.plan === "team" ? <TextInput label="Seats" name="seats" type="number" /> : null}
            <div className="row" role="group" aria-label="Contact">
              <span className="label">Contact</span>
              <span className="choices">
                <label>
                  <Field type="radio" name="contact" value="email" data-testid="contact-email" />
                  Email
                </label>
                <label>
                  <Field type="radio" name="contact" value="phone" data-testid="contact-phone" />
                  Phone
                </label>
              </span>
            </div>
            <div className="row">
              <span className="label" />
              <span className="choices">
                <label>
                  <Field type="checkbox" name="terms" data-testid="input-terms" />
                  Accept terms
                </label>
                <label>
                  <Field type="checkbox" name="newsletter" data-testid="input-newsletter" />
                  Newsletter
                </label>
              </span>
              <ErrorMessage name="terms">
                {(message) => (
                  <span className="error" data-testid="error-terms">
                    {message}
                  </span>
                )}
              </ErrorMessage>
            </div>
            <div className="actions">
              <button type="submit" className="primary" disabled={isSubmitting} data-testid="submit">
                {isSubmitting ? "Saving..." : "Sign up"}
              </button>
              <button type="reset" data-testid="reset">
                Reset
              </button>
              <span className="meta" data-testid="submit-count">
                Attempts: {submitCount}
              </span>
            </div>
            {status ? (
              <p className={`status ${status.kind}`} data-testid="status">
                {status.text}
              </p>
            ) : null}
            <StatePanel />
          </Form>
        )}
      </Formik>
    </main>
  );
}
