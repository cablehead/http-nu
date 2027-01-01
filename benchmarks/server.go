// The benchmark's pages on Go's net/http. serve.nu has the same ones on
// http-nu.
package main

import (
	"encoding/json"
	"fmt"
	"html/template"
	"log"
	"net/http"
	"os"
	"time"
)

type record struct {
	ID    int    `json:"id"`
	Name  string `json:"name"`
	Price int    `json:"price"`
	Stock int    `json:"stock"`
}

var table = template.Must(template.New("table").Parse(`<table>
<tr><th>id</th><th>name</th><th>price</th><th>stock</th></tr>
{{ range . }}
<tr><td>{{ .ID }}</td><td>{{ .Name }}</td><td>{{ .Price }}</td><td>{{ if .Stock }}{{ .Stock }}{{ else }}none{{ end }}</td></tr>
{{ end }}
</table>
`))

func answer(w http.ResponseWriter, value any) {
	w.Header().Set("Content-Type", "application/json")
	json.NewEncoder(w).Encode(value)
}

func main() {
	var records []record
	for i := 1; i <= 100; i++ {
		records = append(records, record{i, fmt.Sprintf("item %d", i), i * 7 % 50, i % 3})
	}

	http.HandleFunc("GET /hello", func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprint(w, "hello")
	})
	http.HandleFunc("POST /form", func(w http.ResponseWriter, r *http.Request) {
		var form struct {
			Name string
			Age  int
		}
		if err := json.NewDecoder(r.Body).Decode(&form); err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		answer(w, map[string]any{"hello": form.Name, "next": form.Age + 1})
	})
	http.HandleFunc("GET /records", func(w http.ResponseWriter, r *http.Request) {
		var some []record
		for _, r := range records {
			if r.Stock > 0 && r.Price < 25 {
				some = append(some, r)
			}
		}
		answer(w, map[string]any{"records": some})
	})
	http.HandleFunc("GET /table", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		table.Execute(w, records)
	})
	http.HandleFunc("GET /live", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		for i := 1; i <= 20; i++ {
			time.Sleep(100 * time.Millisecond)
			fmt.Fprintf(w, "data: update %d\n\n", i)
			w.(http.Flusher).Flush()
		}
	})
	http.Handle("GET /", http.FileServer(http.Dir(os.Getenv("BENCH_FILES"))))

	log.Fatal(http.ListenAndServe(os.Args[1], nil))
}
