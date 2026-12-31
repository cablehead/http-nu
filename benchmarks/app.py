# The benchmark's pages on Flask. serve.nu has the same ones on http-nu.
import os
import time

from flask import Flask, Response, render_template, request, send_from_directory

app = Flask(__name__, template_folder=".")
records = [{"id": i, "name": f"item {i}", "price": i * 7 % 50, "stock": i % 3} for i in range(1, 101)]


@app.get("/hello")
def hello():
    return "hello"


@app.post("/form")
def form():
    return {"hello": request.json["name"], "next": request.json["age"] + 1}


@app.get("/records")
def some_records():
    return {"records": [r for r in records if r["stock"] > 0 and r["price"] < 25]}


@app.get("/table")
def table():
    return render_template("table.html", records=records)


@app.get("/live")
def live():
    def updates():
        for i in range(1, 21):
            time.sleep(0.1)
            yield f"data: update {i}\n\n"

    return Response(updates(), mimetype="text/event-stream")


@app.get("/<path:name>")
def file(name):
    return send_from_directory(os.environ["BENCH_FILES"], name)
