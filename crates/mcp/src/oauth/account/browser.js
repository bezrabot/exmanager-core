"use strict";

const login = document.querySelector("#credential-login");
const setup = document.querySelector("#set-password");
const status = document.querySelector("#account-status");
let busy = false;

async function post(operation, body = {}) {
    const response = await fetch(`/account/${operation}`, {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify(body),
    });
    if (response.status === 429) throw new Error("Слишком много попыток. Попробуйте через минуту.");
    if (response.status === 401) throw new Error("Не удалось подтвердить вход или изменить настройки. Проверьте имя и способ входа или воспользуйтесь приглашением.");
    if (response.status === 409) throw new Error("Уже добавлено максимальное число ключей доступа.");
    if (!response.ok) throw new Error("Не удалось выполнить запрос. Попробуйте ещё раз.");
    return response.status === 204 ? undefined : response.json();
}

function action(run) {
    return async event => {
        event.preventDefault();
        if (busy) return;
        busy = true;
        status.textContent = "";
        try {
            await run();
        } catch (error) {
            status.textContent = error instanceof DOMException
                ? "Не удалось получить ключ доступа. Проверьте устройство и попробуйте ещё раз."
                : error.message;
        } finally {
            busy = false;
        }
    };
}

async function passkey(operation, body) {
    const api = window.PublicKeyCredential;
    if (!api?.parseCreationOptionsFromJSON || !api?.parseRequestOptionsFromJSON) {
        throw new Error("Для входа с ключом доступа откройте страницу в новом браузере.");
    }
    const options = await post(`passkey/${operation}/start`, body);
    const credential = operation === "enroll"
        ? await navigator.credentials.create({publicKey: api.parseCreationOptionsFromJSON(options.publicKey)})
        : await navigator.credentials.get({publicKey: api.parseRequestOptionsFromJSON(options.publicKey)});
    if (!credential) throw new Error("Устройство не вернуло ключ доступа.");
    await post(`passkey/${operation}/finish`, credential.toJSON());
}

if (login) {
    login.addEventListener("submit", action(async () => {
        const {person, password} = login.elements;
        const body = {person: person.value, password: password.value};
        password.value = "";
        await post("password/login", body);
        location.reload();
    }));
    document.querySelector("#use-passkey").addEventListener("click", action(async () => {
        if (!login.elements.person.reportValidity()) return;
        await passkey("login", {person: login.elements.person.value});
        location.reload();
    }));
}
if (setup) {
    setup.addEventListener("submit", action(async () => {
        const password = setup.elements.password;
        const body = {password: password.value};
        password.value = "";
        await post("password/set", body);
        status.textContent = "Пароль сохранён.";
    }));
    document.querySelector("#add-passkey").addEventListener("click", action(async () => {
        await passkey("enroll");
        status.textContent = "Ключ доступа добавлен.";
    }));
    for (const [id, operation, question, message] of [
        ["remove-passkeys", "passkey/remove", "Удалить все ключи доступа?", "Ключи доступа удалены."],
        ["remove-password", "password/remove", "Удалить пароль?", "Пароль удалён."],
    ]) {
        document.querySelector(`#${id}`).addEventListener("click", action(async () => {
            if (!confirm(question)) return;
            await post(operation);
            status.textContent = message;
        }));
    }
}
